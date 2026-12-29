use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use nagi_localization::{LocaleContext, LocaleId, MessageId};
use nagi_notification_core::*;

#[test]
fn notification_and_localized_ids_reject_malformed_values() {
    assert!(NotificationId::new([0; 16]).is_err());
    assert!(NotificationId::new([1; 16]).is_ok());
    assert!(MessageId::new("bad key").is_err());

    let key = MessageId::new("notify.test.title").unwrap();
    let argument =
        LocalizedArgument::new("count", ArgumentValue::Unsigned(2), Sensitivity::Public).unwrap();
    assert!(LocalizedMessage::new(key, vec![argument]).is_ok());
    assert!(LocalizedArgument::new(
        "bad name",
        ArgumentValue::Text("x".into()),
        Sensitivity::Public
    )
    .is_err());
    assert!(LocalizedMessage::new(
        MessageId::new("notify.test.title").unwrap(),
        vec![
            LocalizedArgument::new("count", ArgumentValue::Unsigned(1), Sensitivity::Public)
                .unwrap(),
            LocalizedArgument::new("count", ArgumentValue::Unsigned(2), Sensitivity::Public)
                .unwrap(),
        ],
    )
    .is_err());
    assert!(
        NotificationContent::user_text("x".repeat(MAX_CONTENT_BYTES + 1), Sensitivity::Public)
            .is_err()
    );
}

#[test]
fn request_rejects_direct_user_text_that_the_constructor_would_reject() {
    for (text, error) in [
        (" \t\n".to_owned(), ValidationError::EmptyContent),
        (
            "é".repeat(MAX_CONTENT_BYTES / 2 + 1),
            ValidationError::ContentTooLarge,
        ),
    ] {
        assert_eq!(
            PublishRequest::new(
                (),
                NotificationContent::Redacted,
                NotificationContent::UserText {
                    text,
                    sensitivity: Sensitivity::Public
                },
                Priority::Normal,
                Severity::Informational,
                None,
                None,
                Vec::new(),
            ),
            Err(error),
        );
    }
    assert!(
        NotificationContent::user_text("é".repeat(MAX_CONTENT_BYTES / 2), Sensitivity::Public,)
            .is_ok()
    );
}

#[test]
fn notification_bounds_argument_names_before_collecting_descriptors() {
    let long_name = "a".repeat(MAX_CONTENT_BYTES + 1);
    assert!(matches!(
        LocalizedArgument::new(&long_name, ArgumentValue::Unsigned(1), Sensitivity::Public),
        Err(ValidationError::InvalidArgumentName),
    ));
    assert!(matches!(
        ActionParameter::new(&long_name, ActionValue::Unsigned(1), Sensitivity::Public),
        Err(ValidationError::InvalidArgumentName),
    ));
}

#[test]
fn request_rejects_duplicate_action_ids() {
    let open =
        ActionDescriptor::new(ActionId::new("notes.open").unwrap(), None, Vec::new()).unwrap();
    let close =
        ActionDescriptor::new(ActionId::new("notes.close").unwrap(), None, Vec::new()).unwrap();
    let request = |actions| {
        PublishRequest::new(
            (),
            NotificationContent::Redacted,
            NotificationContent::Redacted,
            Priority::Normal,
            Severity::Informational,
            None,
            None,
            actions,
        )
    };
    assert!(request(vec![open.clone(), close.clone()]).is_ok());
    assert_eq!(
        request(vec![open.clone(), close, open]),
        Err(ValidationError::InvalidActionId),
    );
}

#[test]
fn malformed_action_descriptors_are_rejected_before_publish() {
    for invalid_id in ["", ".notes.open", "notes.", "Notes.open", "../notes"] {
        assert!(
            ActionId::new(invalid_id).is_err(),
            "accepted {invalid_id:?}"
        );
    }

    let action_id = ActionId::new("notes.open").unwrap();
    let duplicate_parameters = vec![
        ActionParameter::new("item", ActionValue::Unsigned(1), Sensitivity::Public).unwrap(),
        ActionParameter::new("item", ActionValue::Unsigned(2), Sensitivity::Public).unwrap(),
    ];
    assert!(matches!(
        ActionDescriptor::new(action_id.clone(), None, duplicate_parameters),
        Err(ValidationError::DuplicateArgument)
    ));

    let too_many_parameters = (0..=MAX_ACTION_PARAMETERS)
        .map(|index| {
            ActionParameter::new(
                format!("p{index}"),
                ActionValue::Boolean(true),
                Sensitivity::Public,
            )
            .unwrap()
        })
        .collect();
    assert!(matches!(
        ActionDescriptor::new(action_id.clone(), None, too_many_parameters),
        Err(ValidationError::TooManyActionParameters)
    ));

    let individually_bounded_but_oversized_descriptor = vec![
        ActionParameter::new(
            "first",
            ActionValue::Text("x".repeat(MAX_CONTENT_BYTES / 2 + 1)),
            Sensitivity::Public,
        )
        .unwrap(),
        ActionParameter::new(
            "second",
            ActionValue::Text("y".repeat(MAX_CONTENT_BYTES / 2 + 1)),
            Sensitivity::Public,
        )
        .unwrap(),
    ];
    assert!(matches!(
        ActionDescriptor::new(
            action_id,
            None,
            individually_bounded_but_oversized_descriptor
        ),
        Err(ValidationError::ContentTooLarge)
    ));
}

#[derive(Clone)]
struct TestCaller {
    profile: String,
    allow_record_operations: bool,
}

#[derive(Clone)]
struct Shared(Rc<RefCell<MockState>>);

struct MockState {
    denied: Vec<NotificationOperation>,
    policy: Result<PolicyDecision, AdapterFailure>,
    source_available: bool,
    action_available: ActionAvailability,
    action_provider_calls: usize,
    view_sensitive: bool,
    redact_boundary: Option<RedactionBoundary>,
    reject_localization: bool,
    invalid_source_localization: bool,
    accepted_locales: BTreeSet<String>,
    policy_calls: Vec<(String, Priority, Severity, Timestamp)>,
    action_provider_error: bool,
    resolved_descriptors: Vec<ActionDescriptor>,
    attribution_sensitivity: Sensitivity,
}

impl Default for MockState {
    fn default() -> Self {
        Self {
            denied: Vec::new(),
            policy: Ok(PolicyDecision::Permit),
            source_available: true,
            action_available: ActionAvailability::Available,
            action_provider_calls: 0,
            view_sensitive: false,
            redact_boundary: None,
            reject_localization: false,
            invalid_source_localization: false,
            accepted_locales: BTreeSet::from([
                "notify.test.title".into(),
                "notify.test.body".into(),
                "notify.test.action".into(),
            ]),
            policy_calls: Vec::new(),
            action_provider_error: false,
            resolved_descriptors: Vec::new(),
            attribution_sensitivity: Sensitivity::Public,
        }
    }
}

impl Shared {
    fn new() -> Self {
        Self(Rc::new(RefCell::new(MockState::default())))
    }
}

struct MockAdapters(Shared);

impl NotificationAdapters for MockAdapters {
    type Caller = TestCaller;
    type Profile = String;
    type Source = String;

    fn profile_scope(&mut self, caller: &Self::Caller) -> Result<Self::Profile, AdapterFailure> {
        if caller.profile.is_empty() {
            Err(AdapterFailure::Rejected)
        } else {
            Ok(caller.profile.clone())
        }
    }

    fn profile_correlation(&self, profile: &Self::Profile) -> SafeProfileCorrelation {
        let mut bytes = [0; 16];
        for (destination, source) in bytes.iter_mut().zip(profile.as_bytes()) {
            *destination = *source;
        }
        SafeProfileCorrelation::new(bytes)
    }

    fn authenticate_source(
        &mut self,
        _caller: &Self::Caller,
        source: &Self::Source,
    ) -> Result<VerifiedSource<Self::Source>, AdapterFailure> {
        if source.is_empty()
            || source.len() > 96
            || !source.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
            })
            || !source.contains('.')
        {
            return Err(AdapterFailure::Rejected);
        }
        let kind = if source.starts_with("service.") {
            SourceKind::SystemService
        } else {
            SourceKind::Application
        };
        let attribution = if self.0 .0.borrow().invalid_source_localization {
            NotificationContent::localized(
                LocalizedMessage::new(MessageId::new("notify.unknown.source").unwrap(), Vec::new())
                    .map_err(|_| AdapterFailure::Rejected)?,
            )
        } else {
            let sensitivity = self.0 .0.borrow().attribution_sensitivity;
            NotificationContent::user_text("Notes", sensitivity)
                .map_err(|_| AdapterFailure::Rejected)?
        };
        let diagnostic_reference =
            SafeSourceReference::new(source.clone()).map_err(|_| AdapterFailure::Rejected)?;
        Ok(VerifiedSource::from_identity_adapter(
            source.clone(),
            kind,
            attribution,
            diagnostic_reference,
        ))
    }

    fn revalidate_source(
        &mut self,
        _caller: &Self::Caller,
        _source: &VerifiedSource<Self::Source>,
    ) -> Result<(), AdapterFailure> {
        if self.0 .0.borrow().source_available {
            Ok(())
        } else {
            Err(AdapterFailure::StaleIdentity)
        }
    }

    fn authorize(
        &mut self,
        caller: &Self::Caller,
        _profile: &Self::Profile,
        source: Option<&VerifiedSource<Self::Source>>,
        operation: NotificationOperation,
    ) -> CapabilityDecision {
        let state = self.0 .0.borrow();
        if state.denied.contains(&operation)
            || (source.is_some() && !caller.allow_record_operations)
        {
            CapabilityDecision::deny()
        } else {
            CapabilityDecision {
                allowed: true,
                may_view_sensitive: state.view_sensitive,
            }
        }
    }

    fn quiet_focus_decision(
        &mut self,
        source: &VerifiedSource<Self::Source>,
        priority: Priority,
        severity: Severity,
        now: Timestamp,
    ) -> Result<PolicyDecision, AdapterFailure> {
        let mut state = self.0 .0.borrow_mut();
        state
            .policy_calls
            .push((source.identity().clone(), priority, severity, now));
        state.policy
    }

    fn validate_localized(&mut self, message: &LocalizedMessage) -> Result<(), AdapterFailure> {
        let state = self.0 .0.borrow();
        if state.reject_localization
            || !state
                .accepted_locales
                .contains(message.message_id().as_str())
        {
            Err(AdapterFailure::InvalidLocalization)
        } else {
            Ok(())
        }
    }

    fn render_localized(
        &mut self,
        message: &LocalizedMessage,
        locale: &LocaleContext,
    ) -> Result<String, AdapterFailure> {
        let mut rendered = format!(
            "{}@{}",
            message.message_id().as_str(),
            locale.system_language.as_str()
        );
        for argument in message.arguments() {
            let value = match argument.value() {
                ArgumentValue::Text(value) => value.clone(),
                ArgumentValue::Signed(value) => value.to_string(),
                ArgumentValue::Unsigned(value) => value.to_string(),
                ArgumentValue::Boolean(value) => value.to_string(),
                ArgumentValue::Redacted => "<redacted>".to_owned(),
            };
            rendered.push_str(&format!(" {}={value}", argument.name()));
        }
        Ok(rendered)
    }

    fn render_redacted(&mut self, locale: &LocaleContext) -> Result<String, AdapterFailure> {
        Ok(format!("redacted@{}", locale.system_language.as_str()))
    }

    fn must_redact(
        &mut self,
        boundary: RedactionBoundary,
        _source: &VerifiedSource<Self::Source>,
        _sensitivity: Sensitivity,
    ) -> bool {
        self.0 .0.borrow().redact_boundary == Some(boundary)
    }

    fn resolve_action_descriptor(
        &mut self,
        _source: &VerifiedSource<Self::Source>,
        descriptor: &ActionDescriptor,
    ) -> Result<ActionAvailability, AdapterFailure> {
        let mut state = self.0 .0.borrow_mut();
        state.action_provider_calls += 1;
        state.resolved_descriptors.push(descriptor.clone());
        if state.action_provider_error {
            return Err(AdapterFailure::Unavailable);
        }
        Ok(state.action_available)
    }

    fn migrate_snapshot(
        &mut self,
        snapshot: NotificationSnapshot<Self::Source>,
    ) -> Result<NotificationSnapshot<Self::Source>, AdapterFailure> {
        if snapshot.schema_version() != 0 {
            return Err(AdapterFailure::MigrationFailed);
        }
        Ok(NotificationSnapshot::from_parts(
            NOTIFICATION_STORE_SCHEMA_VERSION,
            snapshot.generation(),
            snapshot.records().to_vec(),
        ))
    }
}

#[derive(Clone)]
struct FakeClock(Rc<Cell<u64>>);

impl FakeClock {
    fn new(now: u64) -> Self {
        Self(Rc::new(Cell::new(now)))
    }

    fn set(&self, now: u64) {
        self.0.set(now);
    }
}

impl NotificationClock for FakeClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.0.get())
    }
}

struct SequenceIds {
    next: u128,
    first_pair: Option<[u128; 2]>,
}

impl SequenceIds {
    fn increasing(next: u128) -> Self {
        Self {
            next,
            first_pair: None,
        }
    }

    fn with_reversed_first_pair() -> Self {
        Self {
            next: 1,
            first_pair: Some([2, 1]),
        }
    }
}

impl NotificationIdGenerator for SequenceIds {
    fn next_id(&mut self) -> Result<NotificationId, AdapterFailure> {
        let value = match (self.first_pair, self.next) {
            (Some([first, _]), 1) => first,
            (Some([_, second]), 2) => second,
            _ => self.next,
        };
        self.next += 1;
        NotificationId::new(value.to_be_bytes()).map_err(|_| AdapterFailure::Rejected)
    }
}

type ObservedSnapshots = Rc<RefCell<Vec<(String, NotificationSnapshot<String>)>>>;

#[derive(Clone)]
struct StoreControl {
    fail_next_commit: Rc<Cell<bool>>,
    concurrent_commit: Rc<RefCell<Option<NotificationSnapshot<String>>>>,
    commit_attempts: Rc<Cell<usize>>,
    load_attempts: Rc<Cell<usize>>,
    snapshots: ObservedSnapshots,
}

impl StoreControl {
    fn snapshot(&self, profile: &str) -> Option<NotificationSnapshot<String>> {
        self.snapshots
            .borrow()
            .iter()
            .find(|(existing, _)| existing == profile)
            .map(|(_, snapshot)| snapshot.clone())
    }
}

struct TestStore {
    inner: InMemoryNotificationPersistence<String, String>,
    control: StoreControl,
}

impl TestStore {
    fn new(quota: StoreQuota) -> Self {
        let control = StoreControl {
            fail_next_commit: Rc::new(Cell::new(false)),
            concurrent_commit: Rc::new(RefCell::new(None)),
            commit_attempts: Rc::new(Cell::new(0)),
            load_attempts: Rc::new(Cell::new(0)),
            snapshots: Rc::new(RefCell::new(Vec::new())),
        };
        Self {
            inner: InMemoryNotificationPersistence::new(quota).unwrap(),
            control,
        }
    }

    fn sync_observed_snapshot(&self, profile: &String) {
        let mut snapshots = self.control.snapshots.borrow_mut();
        snapshots.retain(|(existing, _)| existing != profile);
        if let Some(snapshot) = self.inner.snapshot(profile) {
            snapshots.push((profile.clone(), snapshot.clone()));
        }
    }
}

impl NotificationPersistence<String, String> for TestStore {
    fn load(&mut self, profile: &String) -> Result<StoreLoad<String>, PersistenceError> {
        self.control
            .load_attempts
            .set(self.control.load_attempts.get().saturating_add(1));
        let result = self.inner.load(profile)?;
        self.sync_observed_snapshot(profile);
        Ok(result)
    }

    fn commit_atomic(
        &mut self,
        profile: &String,
        expected_generation: u64,
        next: NotificationSnapshot<String>,
    ) -> Result<(), PersistenceError> {
        self.control
            .commit_attempts
            .set(self.control.commit_attempts.get().saturating_add(1));
        if self.control.fail_next_commit.replace(false) {
            return Err(PersistenceError::Unavailable);
        }
        let concurrent = self.control.concurrent_commit.borrow_mut().take();
        if let Some(concurrent) = concurrent {
            self.inner
                .commit_atomic(profile, expected_generation, concurrent)?;
            self.sync_observed_snapshot(profile);
        }
        self.inner
            .commit_atomic(profile, expected_generation, next)?;
        self.sync_observed_snapshot(profile);
        Ok(())
    }

    fn usage(&self) -> StoreUsage {
        self.inner.usage()
    }
}

#[derive(Clone)]
struct DiagnosticsControl {
    events: Rc<RefCell<Vec<NotificationDiagnosticEvent>>>,
    fail: Rc<Cell<bool>>,
}

struct TestDiagnostics(DiagnosticsControl);

impl NotificationDiagnosticsSink for TestDiagnostics {
    fn emit(&mut self, event: NotificationDiagnosticEvent) -> Result<(), AdapterFailure> {
        if self.0.fail.get() {
            Err(AdapterFailure::Unavailable)
        } else {
            self.0.events.borrow_mut().push(event);
            Ok(())
        }
    }
}

type TestService =
    NotificationService<MockAdapters, TestStore, FakeClock, SequenceIds, TestDiagnostics>;

fn make_service(
    quota: StoreQuota,
) -> (
    TestService,
    Shared,
    FakeClock,
    StoreControl,
    DiagnosticsControl,
) {
    service_with(quota, PolicyFailureMode::Reject, TestStore::new(quota))
}

fn service_with(
    quota: StoreQuota,
    failure_mode: PolicyFailureMode,
    store: TestStore,
) -> (
    TestService,
    Shared,
    FakeClock,
    StoreControl,
    DiagnosticsControl,
) {
    service_with_ids(quota, failure_mode, store, SequenceIds::increasing(1))
}

fn service_with_ids(
    quota: StoreQuota,
    failure_mode: PolicyFailureMode,
    store: TestStore,
    ids: SequenceIds,
) -> (
    TestService,
    Shared,
    FakeClock,
    StoreControl,
    DiagnosticsControl,
) {
    let shared = Shared::new();
    let clock = FakeClock::new(100);
    let store_control = store.control.clone();
    let diagnostics_control = DiagnosticsControl {
        events: Rc::new(RefCell::new(Vec::new())),
        fail: Rc::new(Cell::new(false)),
    };
    let service = NotificationService::new(
        MockAdapters(shared.clone()),
        store,
        clock.clone(),
        ids,
        TestDiagnostics(diagnostics_control.clone()),
        quota,
        failure_mode,
    )
    .unwrap();
    (service, shared, clock, store_control, diagnostics_control)
}

fn caller(profile: &str) -> TestCaller {
    TestCaller {
        profile: profile.into(),
        allow_record_operations: true,
    }
}

fn public_text(text: &str) -> NotificationContent {
    NotificationContent::user_text(text, Sensitivity::Public).unwrap()
}

fn sensitive_text(text: &str) -> NotificationContent {
    NotificationContent::user_text(text, Sensitivity::Sensitive).unwrap()
}

fn localized(key: &str) -> NotificationContent {
    NotificationContent::localized(
        LocalizedMessage::new(MessageId::new(key).unwrap(), Vec::new()).unwrap(),
    )
}

fn action(id: &str) -> ActionDescriptor {
    ActionDescriptor::new(ActionId::new(id).unwrap(), None, Vec::new()).unwrap()
}

fn request(
    source: &str,
    title: NotificationContent,
    body: NotificationContent,
    priority: Priority,
    expires_at: Option<Timestamp>,
    grouping_key: Option<GroupingKey>,
    actions: Vec<ActionDescriptor>,
) -> PublishRequest<String> {
    PublishRequest::new(
        source.into(),
        title,
        body,
        priority,
        Severity::Informational,
        expires_at,
        grouping_key,
        actions,
    )
    .unwrap()
}

fn publish(
    service: &mut TestService,
    profile: &str,
    req: PublishRequest<String>,
) -> NotificationId {
    service.publish(&caller(profile), req).unwrap().id
}

fn query_active(service: &mut TestService, profile: &str) -> Vec<NotificationSummary> {
    service
        .query(
            &caller(profile),
            NotificationQuery {
                limit: 100,
                ..NotificationQuery::default()
            },
        )
        .unwrap()
}

fn locale() -> LocaleContext {
    LocaleContext::new(
        LocaleId::parse("ja-JP").unwrap(),
        LocaleId::parse("en-US").unwrap(),
    )
}

#[test]
fn source_identity_and_localization_adapters_reject_invalid_values() {
    let (mut service, shared, _, _, _) = make_service(StoreQuota::default());
    let invalid = PublishRequest::new(
        "../notes".into(),
        public_text("title"),
        public_text("body"),
        Priority::Normal,
        Severity::Informational,
        None,
        None,
        Vec::new(),
    )
    .unwrap();
    assert_eq!(
        service.publish(&caller("A"), invalid),
        Err(NotificationError::SourceRejected)
    );

    shared.0.borrow_mut().reject_localization = true;
    let invalid_key = request(
        "app.notes",
        localized("notify.test.title"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    );
    assert_eq!(
        service.publish(&caller("A"), invalid_key),
        Err(NotificationError::LocalizationRejected)
    );

    shared.0.borrow_mut().reject_localization = false;
    shared.0.borrow_mut().invalid_source_localization = true;
    assert_eq!(
        service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::LocalizationRejected)
    );
}

#[test]
fn localized_title_and_body_use_shared_message_ids_and_selected_locale_adapter() {
    let (mut service, _, _, _, _) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            localized("notify.test.title"),
            localized("notify.test.body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    let view = service.ui_view(&caller("A"), id, &locale()).unwrap();
    assert!(view.title.starts_with("notify.test.title@ja-JP"));
    assert!(view.body.starts_with("notify.test.body@ja-JP"));
}

#[test]
fn home_selects_one_visible_notification_in_the_callers_profile() {
    let (mut service, shared, clock, store, _) = make_service(StoreQuota::default());
    let first = publish(&mut service, "A", plain_request("first"));
    let urgent = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            localized("notify.test.title"),
            public_text("urgent"),
            Priority::Urgent,
            Some(Timestamp(110)),
            None,
            Vec::new(),
        ),
    );
    let viewer = caller("A");
    let before = store.load_attempts.get();
    let view = service
        .read_home_notification(&viewer, &locale())
        .unwrap()
        .unwrap();
    assert_eq!(store.load_attempts.get(), before + 1);
    assert_eq!(view.id, urgent);
    assert!(view.title.starts_with("notify.test.title@ja-JP"));
    assert_eq!(
        service.read_home_notification(&caller("B"), &locale()),
        Ok(None)
    );

    clock.set(110);
    let view = service
        .read_home_notification(&viewer, &locale())
        .unwrap()
        .unwrap();
    assert_eq!(view.id, first);
    let unauthorized = TestCaller {
        allow_record_operations: false,
        ..viewer.clone()
    };
    assert_eq!(
        service.read_home_notification(&unauthorized, &locale()),
        Ok(None)
    );
    shared
        .0
        .borrow_mut()
        .denied
        .push(NotificationOperation::List);
    let before_denied = store.load_attempts.get();
    assert_eq!(
        service.read_home_notification(&viewer, &locale()),
        Err(NotificationError::PermissionDenied)
    );
    assert_eq!(store.load_attempts.get(), before_denied);
    shared.0.borrow_mut().denied.clear();
    service.dismiss(&viewer, first).unwrap();
    assert_eq!(service.read_home_notification(&viewer, &locale()), Ok(None));
    assert_eq!(store.commit_attempts.get(), 3);
}

#[test]
fn query_applies_source_group_and_read_state_before_the_limit() {
    let (mut service, _, _, _, _) = make_service(StoreQuota::default());
    let mut send = |source: &str, group: &str, priority| {
        publish(
            &mut service,
            "A",
            request(
                source,
                public_text("title"),
                public_text("body"),
                priority,
                None,
                Some(GroupingKey::new(group).unwrap()),
                Vec::new(),
            ),
        )
    };
    // Each urgent notification misses exactly one filter and would otherwise rank first.
    send("app.mail", "thread.b", Priority::Urgent);
    send("app.notes", "thread.a", Priority::Urgent);
    let read = send("app.notes", "thread.b", Priority::Urgent);
    let low = send("app.notes", "thread.b", Priority::Low);
    let normal = send("app.notes", "thread.b", Priority::Normal);

    let caller = caller("A");
    service.mark_read(&caller, read).unwrap();
    let query = NotificationQuery {
        source: Some("app.notes".into()),
        grouping_key: Some(GroupingKey::new("thread.b").unwrap()),
        read_state: Some(ReadState::Unread),
        limit: 1,
        ..NotificationQuery::default()
    };
    for expected in [normal, low] {
        let results = service.query(&caller, query.clone()).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, expected);
        service.mark_read(&caller, expected).unwrap();
    }
    assert!(service.query(&caller, query).unwrap().is_empty());
}

#[test]
fn query_order_is_deterministic_by_group_then_priority_then_time_and_id() {
    let (mut service, _, clock, _, _) = make_service(StoreQuota::default());
    let z_group = GroupingKey::new("thread.z").unwrap();
    let a_group = GroupingKey::new("thread.a").unwrap();
    let z = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("z"),
            public_text("z"),
            Priority::Urgent,
            None,
            Some(z_group),
            Vec::new(),
        ),
    );
    clock.set(101);
    let a_normal = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("normal"),
            public_text("normal"),
            Priority::Normal,
            None,
            Some(a_group.clone()),
            Vec::new(),
        ),
    );
    clock.set(102);
    let a_urgent = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("urgent"),
            public_text("urgent"),
            Priority::Urgent,
            None,
            Some(a_group),
            Vec::new(),
        ),
    );

    let ids: Vec<_> = query_active(&mut service, "A")
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(ids, [a_urgent, a_normal, z]);
}

#[test]
fn a_thousand_unread_notifications_follow_query_order_and_quotas() {
    use std::cmp::Reverse;

    let full_batch = StoreQuota {
        max_notifications_per_profile: 1_000,
        max_query_results: 1_000,
        ..StoreQuota::default()
    };
    let priorities = [
        Priority::Urgent,
        Priority::High,
        Priority::Normal,
        Priority::Low,
    ];
    for quota in [StoreQuota::default(), full_batch] {
        let (mut service, _, clock, store, _) = service_with_ids(
            quota,
            PolicyFailureMode::Reject,
            TestStore::new(quota),
            SequenceIds::with_reversed_first_pair(),
        );
        let mut expected = Vec::new();
        for i in 0..=1_000 {
            // Each tick covers three groups and four priorities, with two IDs per tie.
            let group = [Some("thread.z"), Some("thread.a"), None][(i / 2) % 3];
            let priority_order = (i / 6) % priorities.len();
            let time = 100 + (i / 24) as u64;
            clock.set(time);
            let req = request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                priorities[priority_order],
                None,
                group.map(|name| GroupingKey::new(name).unwrap()),
                Vec::new(),
            );
            let result = service.publish(&caller("A"), req);
            if i >= quota.max_notifications_per_profile {
                assert_eq!(
                    result,
                    Err(NotificationError::CapacityRejected),
                    "index {i}"
                );
                continue;
            }
            let id = result.unwrap().id;
            expected.push((group, priority_order, Reverse(time), id));
        }

        let snapshot = store.snapshot("A").unwrap();
        assert_eq!(
            snapshot.records().len(),
            quota.max_notifications_per_profile
        );
        let stored: BTreeSet<_> = snapshot.records().iter().map(|item| item.id()).collect();
        assert_eq!(stored, expected.iter().map(|entry| entry.3).collect());

        // The first two entries tie on all preceding keys and were inserted in descending ID order.
        assert!(expected[0] > expected[1]);
        expected.sort_unstable();
        let query = |limit| NotificationQuery {
            limit,
            ..NotificationQuery::default()
        };
        let limit = quota.max_query_results;
        let results = service.query(&caller("A"), query(limit)).unwrap();
        assert_eq!(results.len(), limit);
        for (index, result) in results.iter().enumerate() {
            assert_eq!(result.id, expected[index].3, "index {index}");
        }
        assert_eq!(
            service.query(&caller("A"), query(limit + 1)),
            Err(NotificationError::Validation(
                ValidationError::InvalidQueryLimit
            ))
        );
    }
}

#[test]
fn read_acknowledge_and_dismiss_transitions_are_idempotent_and_keep_audit_record() {
    let (mut service, _, _, store_control, _) = make_service(StoreQuota::default());
    let first = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("one"),
            public_text("one"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    let second = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("two"),
            public_text("two"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(
        service.mark_read(&caller("A"), first).unwrap(),
        MutationOutcome::Changed
    );
    assert_eq!(
        service.mark_read(&caller("A"), first).unwrap(),
        MutationOutcome::Unchanged
    );
    assert_eq!(
        service.acknowledge(&caller("A"), first).unwrap(),
        MutationOutcome::Changed
    );
    assert_eq!(
        service.acknowledge(&caller("A"), first).unwrap(),
        MutationOutcome::Unchanged
    );
    assert_eq!(
        service.dismiss(&caller("A"), second).unwrap(),
        MutationOutcome::Changed
    );
    assert_eq!(
        service.dismiss(&caller("A"), second).unwrap(),
        MutationOutcome::Unchanged
    );

    let unread_only = service
        .query(
            &caller("A"),
            NotificationQuery {
                limit: 10,
                read_state: Some(ReadState::Unread),
                ..NotificationQuery::default()
            },
        )
        .unwrap();
    assert!(unread_only.is_empty());

    let snapshot = store_control.snapshot("A").unwrap();
    assert_eq!(snapshot.records().len(), 2);
    assert_eq!(snapshot.records()[0].read_state(), ReadState::Read);
    assert_eq!(
        snapshot.records()[0].lifecycle(),
        LifecycleState::Acknowledged
    );
    assert_eq!(snapshot.records()[1].lifecycle(), LifecycleState::Dismissed);
    let dismissed_query = service
        .query(
            &caller("A"),
            NotificationQuery {
                limit: 10,
                lifecycle: Some(LifecycleState::Dismissed),
                ..NotificationQuery::default()
            },
        )
        .unwrap();
    assert_eq!(dismissed_query.len(), 1);
}

#[test]
fn expiry_uses_injected_clock_and_excludes_and_cleans_at_the_boundary() {
    let (mut service, _, clock, store_control, _) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            Some(Timestamp(110)),
            None,
            Vec::new(),
        ),
    );
    clock.set(109);
    assert_eq!(query_active(&mut service, "A").len(), 1);
    clock.set(110);
    assert!(query_active(&mut service, "A").is_empty());
    let cleaned = service.cleanup_expired(&caller("A")).unwrap();
    assert_eq!(cleaned.expired, [id]);
    assert!(store_control.snapshot("A").unwrap().records().is_empty());
}

#[test]
fn expiry_cleanup_drains_bounded_batches_without_removing_live_records() {
    let quota = StoreQuota {
        max_notifications_per_profile: MAX_CLEANUP_BATCH + 2,
        ..StoreQuota::default()
    };
    let (mut service, _, clock, store, _) = make_service(quota);
    let caller = caller("A");
    let mut publish_at = |expiry| {
        publish(
            &mut service,
            "A",
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                Some(Timestamp(expiry)),
                None,
                Vec::new(),
            ),
        )
    };
    let live = publish_at(111);
    let expired: BTreeSet<_> = (0..=MAX_CLEANUP_BATCH).map(|_| publish_at(110)).collect();
    clock.set(110);
    let initial = store.snapshot("A").unwrap();

    let first = service.cleanup_expired(&caller).unwrap().expired;
    assert_eq!(first.len(), MAX_CLEANUP_BATCH);
    let first: BTreeSet<_> = first.into_iter().collect();
    assert_eq!(first.len(), MAX_CLEANUP_BATCH);
    assert!(first.is_subset(&expired));
    let remaining: Vec<_> = expired.difference(&first).copied().collect();

    let halfway = store.snapshot("A").unwrap();
    assert_eq!(halfway.generation(), initial.generation() + 1);
    assert_eq!(
        halfway
            .records()
            .iter()
            .map(|record| record.id())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([live, remaining[0]])
    );

    assert_eq!(service.cleanup_expired(&caller).unwrap().expired, remaining);
    let drained = store.snapshot("A").unwrap();
    assert_eq!(drained.generation(), halfway.generation() + 1);
    assert_eq!(drained.records().len(), 1);
    assert_eq!(drained.records()[0].id(), live);

    let attempts = store.commit_attempts.get();
    assert!(service.cleanup_expired(&caller).unwrap().expired.is_empty());
    assert_eq!(store.commit_attempts.get(), attempts);
    assert_eq!(store.snapshot("A").unwrap(), drained);
}

#[test]
fn publish_evicts_expired_items_before_considering_read_or_unread_capacity() {
    let quota = StoreQuota {
        max_notifications_per_profile: 1,
        max_query_results: 1,
        ..StoreQuota::default()
    };
    let (mut service, _, clock, store, _) = make_service(quota);
    let expired = publish(&mut service, "A", expiry_request(Some(Timestamp(101))));
    clock.set(101);
    let next = publish(&mut service, "A", expiry_request(None));
    let snapshot = store.snapshot("A").unwrap();
    assert_eq!(snapshot.records().len(), 1);
    assert_eq!(snapshot.records()[0].id(), next);
    assert_ne!(next, expired);
}

fn expiry_request(expires_at: Option<Timestamp>) -> PublishRequest<String> {
    request(
        "app.notes",
        public_text("title"),
        public_text("body"),
        Priority::Normal,
        expires_at,
        None,
        Vec::new(),
    )
}

#[test]
fn publish_counts_expiry_and_retention_deadlines_without_evicting_live_records() {
    let quota = StoreQuota {
        max_notifications_per_profile: 3,
        max_query_results: 1,
        ..StoreQuota::default()
    };
    let (mut service, shared, clock, store, diagnostics) = make_service(quota);
    let deadline = Timestamp(101);
    publish(&mut service, "A", expiry_request(Some(deadline)));
    let live = publish(&mut service, "A", expiry_request(None));
    shared.0.borrow_mut().policy = Ok(PolicyDecision::SuppressWithRetention(deadline));
    publish(&mut service, "A", expiry_request(None));
    shared.0.borrow_mut().policy = Ok(PolicyDecision::Permit);

    // Both the explicit expiry and the end of suppression free space before eviction.
    clock.set(deadline.0);
    let next = service.publish(&caller("A"), expiry_request(None)).unwrap();
    assert!(next.evicted.is_empty());
    let snapshot = store.snapshot("A").unwrap();
    let ids: Vec<_> = snapshot.records().iter().map(|item| item.id()).collect();
    assert_eq!(ids, [live, next.id]);
    let expired_counts: Vec<_> = diagnostics
        .events
        .borrow()
        .iter()
        .filter(|event| event.code == NotificationEventCode::Expired)
        .map(|event| event.count)
        .collect();
    assert_eq!(expired_counts, [2]);
}

#[test]
fn profiles_are_isolated_for_query_update_and_action() {
    let (mut service, _, _, _, _) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "profile.a",
        request(
            "app.notes",
            public_text("private"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![action("notes.open")],
        ),
    );
    assert!(query_active(&mut service, "profile.b").is_empty());
    assert_eq!(
        service.ui_view(&caller("profile.b"), id, &locale()),
        Err(NotificationError::NotFound)
    );
    assert_eq!(
        service.export(&caller("profile.b"), id),
        Err(NotificationError::NotFound)
    );
    assert_eq!(
        service.dismiss(&caller("profile.b"), id),
        Err(NotificationError::NotFound)
    );
    assert_eq!(
        service.mark_read(&caller("profile.b"), id),
        Err(NotificationError::NotFound)
    );
    assert_eq!(
        service.acknowledge(&caller("profile.b"), id),
        Err(NotificationError::NotFound)
    );
    assert_eq!(
        service.activate_action(
            &caller("profile.b"),
            id,
            &ActionId::new("notes.open").unwrap()
        ),
        Err(NotificationError::NotFound)
    );
    assert_eq!(
        query_active(&mut service, "profile.a")[0].read_state,
        ReadState::Unread
    );
    assert_eq!(
        service.dismiss(&caller("profile.a"), id).unwrap(),
        MutationOutcome::Changed
    );
}

#[test]
fn action_resolution_revalidates_source_and_permission_without_executing_payload() {
    let (mut service, shared, _, _, _) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![action("notes.archive"), action("notes.open")],
        ),
    );
    let action_id = ActionId::new("notes.open").unwrap();

    assert_eq!(
        service.activate_action(&caller("A"), id, &ActionId::new("notes.missing").unwrap()),
        Err(NotificationError::ActionUnavailable)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);

    shared
        .0
        .borrow_mut()
        .denied
        .push(NotificationOperation::ResolveAction);
    assert_eq!(
        service.activate_action(&caller("A"), id, &action_id),
        Err(NotificationError::PermissionDenied)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
    shared.0.borrow_mut().denied.clear();

    shared.0.borrow_mut().source_available = false;
    assert_eq!(
        service.activate_action(&caller("A"), id, &action_id),
        Err(NotificationError::SourceRejected)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
    shared.0.borrow_mut().source_available = true;

    shared.0.borrow_mut().action_available = ActionAvailability::Unavailable;
    assert_eq!(
        service.activate_action(&caller("A"), id, &action_id),
        Err(NotificationError::ActionUnavailable)
    );
    shared.0.borrow_mut().action_available = ActionAvailability::Available;
    assert_eq!(
        service.activate_action(&caller("A"), id, &action_id),
        Ok(ActionResolution {
            notification_id: id,
            action_id,
            availability: ActionAvailability::Available,
        })
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 2);
}

#[test]
fn quiet_focus_policy_permit_defer_suppress_and_provider_failure_are_explicit() {
    let (mut service, shared, clock, _, _) = make_service(StoreQuota::default());
    shared.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(Timestamp(120)));
    let deferred = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("later"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(query_active(&mut service, "A").is_empty());
    clock.set(120);
    assert_eq!(query_active(&mut service, "A")[0].id, deferred);

    shared.0.borrow_mut().policy = Ok(PolicyDecision::SuppressWithRetention(Timestamp(130)));
    let suppressed = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("hidden"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(!query_active(&mut service, "A")
        .iter()
        .any(|item| item.id == suppressed));
    clock.set(130);
    assert!(service
        .cleanup_expired(&caller("A"))
        .unwrap()
        .expired
        .contains(&suppressed));

    shared.0.borrow_mut().policy = Err(AdapterFailure::Unavailable);
    let (mut reject_service, reject_shared, _, _, _) = make_service(StoreQuota::default());
    reject_shared.0.borrow_mut().policy = Err(AdapterFailure::Unavailable);
    assert_eq!(
        reject_service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("fail"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::PolicyUnavailable)
    );
}

#[test]
fn policy_failure_defers_only_when_the_deadline_fits() {
    let quota = StoreQuota::default();
    let (mut service, shared, clock, store, _) = service_with(
        quota,
        PolicyFailureMode::DeferForMillis(25),
        TestStore::new(quota),
    );
    shared.0.borrow_mut().policy = Err(AdapterFailure::Unavailable);
    let retry = request(
        "app.notes",
        public_text("retry later"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    );
    let id = publish(&mut service, "A", retry.clone());
    assert_eq!(
        store.snapshot("A").unwrap().records()[0].delivery(),
        DeliveryState::Deferred {
            until: Timestamp(125)
        }
    );
    assert!(query_active(&mut service, "A").is_empty());
    clock.set(125);
    assert_eq!(query_active(&mut service, "A")[0].id, id);

    clock.set(u64::MAX - 25);
    let last = service.publish(&caller("A"), retry.clone()).unwrap();
    assert_eq!(
        last.delivery,
        DeliveryState::Deferred {
            until: Timestamp(u64::MAX)
        }
    );
    let before = store.snapshot("A").unwrap();
    let attempts = store.commit_attempts.get();
    clock.set(u64::MAX - 24);
    assert_eq!(
        service.publish(&caller("A"), retry),
        Err(NotificationError::PolicyUnavailable)
    );
    assert_eq!(store.commit_attempts.get(), attempts);
    assert_eq!(store.snapshot("A").unwrap(), before);
    assert!(!query_active(&mut service, "A")
        .iter()
        .any(|item| item.id == last.id));
    clock.set(u64::MAX);
    assert!(query_active(&mut service, "A")
        .iter()
        .any(|item| item.id == last.id));
}

#[test]
fn sensitive_content_is_redacted_before_storage_query_ui_export_and_diagnostics() {
    let (mut service, _, _, store_control, diagnostics) = make_service(StoreQuota::default());
    let secret = "private-account-value-42";
    let sensitive_action = ActionDescriptor::new(
        ActionId::new("notes.open").unwrap(),
        None,
        vec![ActionParameter::new(
            "account",
            ActionValue::Text(secret.into()),
            Sensitivity::Sensitive,
        )
        .unwrap()],
    )
    .unwrap();
    let sensitive_title = NotificationContent::localized(
        LocalizedMessage::new(
            MessageId::new("notify.test.title").unwrap(),
            vec![LocalizedArgument::new(
                "account",
                ArgumentValue::Text(secret.into()),
                Sensitivity::Sensitive,
            )
            .unwrap()],
        )
        .unwrap(),
    );
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            sensitive_title,
            sensitive_text(secret),
            Priority::Normal,
            None,
            None,
            vec![sensitive_action],
        ),
    );
    let snapshot = store_control.snapshot("A").unwrap();
    let record = snapshot
        .records()
        .iter()
        .find(|record| record.id() == id)
        .unwrap();
    assert_eq!(record.body(), &NotificationContent::Redacted);
    assert!(
        matches!(record.title(), NotificationContent::Localized(message) if message.arguments()[0].value() == &ArgumentValue::Redacted)
    );
    assert_eq!(
        record.actions()[0].parameters()[0].value(),
        &ActionValue::Redacted
    );

    let queried = service
        .query(&caller("A"), NotificationQuery::default())
        .unwrap();
    assert_eq!(queried[0].body, NotificationContent::Redacted);
    assert_eq!(queried[0].actions, record.actions());
    let ui = service.ui_view(&caller("A"), id, &locale()).unwrap();
    assert_eq!(ui.body, "redacted@ja-JP");
    let exported = service.export(&caller("A"), id).unwrap();
    assert_eq!(exported.body, NotificationContent::Redacted);
    assert_eq!(exported.actions, record.actions());
    let event_log = format!("{:?}", diagnostics.events.borrow());
    assert!(!event_log.contains(secret));
}

#[test]
fn every_non_public_sensitivity_class_is_redacted_before_storage() {
    let (mut service, _, _, store_control, _) = make_service(StoreQuota::default());
    let classes = [
        Sensitivity::Personal,
        Sensitivity::Sensitive,
        Sensitivity::Secret,
    ];
    let ids: Vec<_> = classes
        .into_iter()
        .enumerate()
        .map(|(index, sensitivity)| {
            publish(
                &mut service,
                "A",
                request(
                    "app.notes",
                    NotificationContent::user_text(format!("title-{index}"), sensitivity).unwrap(),
                    NotificationContent::user_text(format!("body-{index}"), sensitivity).unwrap(),
                    Priority::Normal,
                    None,
                    None,
                    Vec::new(),
                ),
            )
        })
        .collect();
    let snapshot = store_control.snapshot("A").unwrap();
    for id in &ids {
        let record = snapshot
            .records()
            .iter()
            .find(|record| record.id() == *id)
            .unwrap();
        assert_eq!(record.title(), &NotificationContent::Redacted);
        assert_eq!(record.body(), &NotificationContent::Redacted);
    }
}

#[test]
fn redaction_policy_can_only_restrict_query_ui_and_export_views() {
    let (mut service, shared, _, _, _) = make_service(StoreQuota::default());
    let open = ActionDescriptor::new(
        ActionId::new("notes.open").unwrap(),
        None,
        vec![ActionParameter::new("page", ActionValue::Unsigned(2), Sensitivity::Public).unwrap()],
    )
    .unwrap();
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("visible"),
            Priority::Normal,
            None,
            None,
            vec![open.clone()],
        ),
    );
    shared.0.borrow_mut().redact_boundary = Some(RedactionBoundary::Query);
    let queried = service
        .query(&caller("A"), NotificationQuery::default())
        .unwrap();
    assert_eq!(queried[0].body, NotificationContent::Redacted);
    assert_eq!(
        queried[0].actions[0].parameters()[0].value(),
        &ActionValue::Redacted
    );
    assert_eq!(
        service.export(&caller("A"), id).unwrap().actions,
        std::slice::from_ref(&open)
    );
    shared.0.borrow_mut().redact_boundary = Some(RedactionBoundary::Ui);
    assert_eq!(
        service.ui_view(&caller("A"), id, &locale()).unwrap().body,
        "redacted@ja-JP"
    );
    shared.0.borrow_mut().redact_boundary = Some(RedactionBoundary::Export);
    let exported = service.export(&caller("A"), id).unwrap();
    assert_eq!(exported.body, NotificationContent::Redacted);
    assert_eq!(
        exported.actions[0].parameters()[0].value(),
        &ActionValue::Redacted
    );
    assert_eq!(query_active(&mut service, "A")[0].actions, [open]);
}

#[test]
fn denied_capability_fails_closed_for_publish_list_read_and_dismiss() {
    let (mut service, shared, _, _, _) = make_service(StoreQuota::default());
    shared
        .0
        .borrow_mut()
        .denied
        .push(NotificationOperation::Publish);
    assert_eq!(
        service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::PermissionDenied)
    );
    shared.0.borrow_mut().denied.clear();
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    shared
        .0
        .borrow_mut()
        .denied
        .push(NotificationOperation::List);
    assert_eq!(
        service.query(&caller("A"), NotificationQuery::default()),
        Err(NotificationError::PermissionDenied)
    );
    shared.0.borrow_mut().denied.clear();
    shared
        .0
        .borrow_mut()
        .denied
        .push(NotificationOperation::Read);
    assert!(query_active(&mut service, "A").is_empty());
    assert_eq!(
        service.ui_view(&caller("A"), id, &locale()),
        Err(NotificationError::PermissionDenied)
    );
    shared.0.borrow_mut().denied = vec![NotificationOperation::Export];
    assert_eq!(service.ui_view(&caller("A"), id, &locale()).unwrap().id, id);
    assert_eq!(
        service.export(&caller("A"), id),
        Err(NotificationError::PermissionDenied)
    );
    shared.0.borrow_mut().denied.clear();
    assert_eq!(service.export(&caller("A"), id).unwrap().id, id);
    shared
        .0
        .borrow_mut()
        .denied
        .push(NotificationOperation::Dismiss);
    assert_eq!(
        service.dismiss(&caller("A"), id),
        Err(NotificationError::PermissionDenied)
    );
}

#[test]
fn failed_atomic_update_preserves_previous_snapshot_and_operation_result() {
    let (mut service, _, _, store_control, _) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    store_control.fail_next_commit.set(true);
    assert_eq!(
        service.dismiss(&caller("A"), id),
        Err(NotificationError::PersistenceUnavailable)
    );
    let record = store_control.snapshot("A").unwrap().records()[0].clone();
    assert_eq!(record.lifecycle(), LifecycleState::Active);
    assert_eq!(record.read_state(), ReadState::Unread);
}

#[test]
fn atomic_commit_rejects_stale_writers_and_nonconsecutive_generations() {
    let mut store = InMemoryNotificationPersistence::new(StoreQuota::default()).unwrap();
    let profile = "A";
    let version = NOTIFICATION_STORE_SCHEMA_VERSION;
    let saved = snapshot_fixture(1, SnapshotGrouping::None, version);
    store.commit_atomic(&profile, 0, saved.clone()).unwrap();
    let usage = store.usage();
    assert!(usage.total_bytes > 0);

    // A stale writer, a repeated generation and a skipped generation must
    // all leave the saved notification intact.
    let empty = |generation| NotificationSnapshot::from_parts(version, generation, Vec::new());
    for (expected, next) in [(0, 1), (1, 1), (1, 3)] {
        assert_eq!(
            store.commit_atomic(&profile, expected, empty(next)),
            Err(PersistenceError::Conflict),
            "expected generation {expected}, proposed {next}"
        );
        assert_eq!(store.snapshot(&profile), Some(&saved));
        assert_eq!(store.usage(), usage);
    }

    store.commit_atomic(&profile, 1, empty(2)).unwrap();
    assert_eq!(store.load(&profile), Ok(StoreLoad::Snapshot(empty(2))));
    assert_eq!(store.usage().profile_count, 1);
    assert_eq!(store.usage().total_bytes, 0);
}

fn competing_service(
    quota: StoreQuota,
    committed: &NotificationSnapshot<String>,
) -> (TestService, StoreControl) {
    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), committed.clone());
    let (service, _, _, store, _) = service_with_ids(
        quota,
        PolicyFailureMode::Reject,
        persistence,
        SequenceIds::increasing(100),
    );
    (service, store)
}

#[test]
fn stale_dismiss_reports_the_conflict_and_preserves_the_winning_publish() {
    let quota = StoreQuota::default();
    let (mut service, _, _, store, diagnostics) = make_service(quota);
    let first = publish(&mut service, "A", plain_request("first notification"));
    let committed = store.snapshot("A").unwrap();
    let (mut competitor, competing_store) = competing_service(quota, &committed);
    let second = publish(
        &mut competitor,
        "A",
        plain_request("concurrent notification"),
    );
    let winner = competing_store.snapshot("A").unwrap();
    assert_eq!(winner.generation(), committed.generation() + 1);
    store.concurrent_commit.replace(Some(winner.clone()));

    let before = diagnostics.events.borrow().len();
    assert_eq!(
        service.dismiss(&caller("A"), first),
        Err(NotificationError::PersistenceConflict)
    );
    assert_eq!(store.commit_attempts.get(), 2);
    assert_eq!(store.snapshot("A"), Some(winner));
    let active = query_active(&mut service, "A");
    assert_eq!(active.len(), 2);
    for id in [first, second] {
        assert!(active
            .iter()
            .any(|row| row.id == id && row.read_state == ReadState::Unread));
    }

    let events = diagnostics.events.borrow();
    let failure = &events[before..];
    assert_eq!(failure.len(), 1);
    assert_eq!(failure[0].code, NotificationEventCode::StoreFailure);
    assert_eq!(
        failure[0].reason,
        Some(NotificationReasonCode::PersistenceConflict)
    );
}

#[test]
fn retrying_mark_read_after_the_same_competing_change_is_a_noop() {
    let quota = StoreQuota::default();
    let (mut service, _, _, store, diagnostics) = make_service(quota);
    let id = publish(&mut service, "A", plain_request("shared notification"));
    let (mut competitor, competing_store) = competing_service(quota, &store.snapshot("A").unwrap());
    assert_eq!(
        competitor.mark_read(&caller("A"), id),
        Ok(MutationOutcome::Changed)
    );
    let winner = competing_store.snapshot("A").unwrap();
    store.concurrent_commit.replace(Some(winner.clone()));

    assert_eq!(
        service.mark_read(&caller("A"), id),
        Err(NotificationError::PersistenceConflict)
    );
    let attempts = store.commit_attempts.get();
    let event_count = diagnostics.events.borrow().len();
    assert_eq!(
        service.mark_read(&caller("A"), id),
        Ok(MutationOutcome::Unchanged)
    );
    assert_eq!(store.commit_attempts.get(), attempts);
    assert_eq!(diagnostics.events.borrow().len(), event_count);
    assert_eq!(store.snapshot("A"), Some(winner));
    let [row]: [NotificationSummary; 1] = query_active(&mut service, "A").try_into().unwrap();
    assert_eq!(row.id, id);
    assert_eq!(row.read_state, ReadState::Read);
}

#[test]
fn reopened_service_retries_expiry_cleanup_against_the_winning_generation() {
    let quota = StoreQuota::default();
    let (mut service, _, clock, store, _) = make_service(quota);
    let expired = publish(&mut service, "A", expiry_request(Some(Timestamp(110))));
    let separate = publish(&mut service, "B", plain_request("separate profile"));
    let other_profile = store.snapshot("B").unwrap();
    let (mut competitor, competing_store) = competing_service(quota, &store.snapshot("A").unwrap());
    let live = publish(&mut competitor, "A", plain_request("competing publish"));
    let winner = competing_store.snapshot("A").unwrap();
    store.concurrent_commit.replace(Some(winner.clone()));

    clock.set(110);
    assert_eq!(
        service.cleanup_expired(&caller("A")),
        Err(NotificationError::PersistenceConflict)
    );
    assert_eq!(store.snapshot("A"), Some(winner.clone()));
    assert_eq!(store.snapshot("B"), Some(other_profile.clone()));
    drop(service);

    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), winner.clone());
    persistence
        .inner
        .inject_snapshot("B".into(), other_profile.clone());
    let (mut reopened, _, clock, after, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    clock.set(110);
    assert_eq!(
        reopened.cleanup_expired(&caller("A")).unwrap().expired,
        [expired]
    );
    let cleaned = after.snapshot("A").unwrap();
    assert_eq!(cleaned.generation(), winner.generation() + 1);
    assert_eq!(cleaned.records().len(), 1);
    assert_eq!(query_active(&mut reopened, "A")[0].id, live);
    assert_eq!(query_active(&mut reopened, "B")[0].id, separate);
    assert_eq!(after.snapshot("B"), Some(other_profile));
    assert!(reopened
        .cleanup_expired(&caller("A"))
        .unwrap()
        .expired
        .is_empty());
    assert_eq!(after.commit_attempts.get(), 1);
}

#[test]
fn corrupt_store_recovers_to_read_only_empty_state_without_inventing_records() {
    let quota = StoreQuota::default();
    let mut store = TestStore::new(quota);
    store
        .inner
        .inject_corruption("A".into(), CorruptionCode::MalformedSnapshot);
    let (mut service, _, _, _, _) = service_with(quota, PolicyFailureMode::Reject, store);
    assert_eq!(
        service.query(&caller("A"), NotificationQuery::default()),
        Err(NotificationError::CorruptState)
    );
    assert_eq!(
        service.query(&caller("A"), NotificationQuery::default()),
        Err(NotificationError::RecoveryReadOnly)
    );
    assert_eq!(
        service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::RecoveryReadOnly)
    );
}

#[test]
fn version_zero_snapshot_migrates_atomically_and_unknown_version_fails_closed() {
    let quota = StoreQuota::default();
    let mut store = TestStore::new(quota);
    store.inner.inject_snapshot(
        "A".into(),
        NotificationSnapshot::from_parts(0, 0, Vec::new()),
    );
    let (mut service, _, _, store_control, _) =
        service_with(quota, PolicyFailureMode::Reject, store);
    assert!(query_active(&mut service, "A").is_empty());
    let migrated = store_control.snapshot("A").unwrap();
    assert_eq!(migrated.schema_version(), NOTIFICATION_STORE_SCHEMA_VERSION);
    assert_eq!(migrated.generation(), 1);

    let mut store = TestStore::new(quota);
    store.inner.inject_snapshot(
        "B".into(),
        NotificationSnapshot::from_parts(99, 0, Vec::new()),
    );
    let (mut service, _, _, _, _) = service_with(quota, PolicyFailureMode::Reject, store);
    assert_eq!(
        service.query(&caller("B"), NotificationQuery::default()),
        Err(NotificationError::UnsupportedSchema)
    );
    assert_eq!(
        service.query(&caller("B"), NotificationQuery::default()),
        Err(NotificationError::RecoveryReadOnly)
    );
}

#[test]
fn failed_migration_commit_preserves_the_old_snapshot_and_isolates_recovery() {
    let quota = StoreQuota::default();
    let original = snapshot_fixture(2, SnapshotGrouping::Shared, 0);
    let mut store = TestStore::new(quota);
    for profile in ["A", "B"] {
        store
            .inner
            .inject_snapshot(profile.into(), original.clone());
    }
    let (mut service, _, _, control, diagnostics) =
        service_with(quota, PolicyFailureMode::Reject, store);
    control.fail_next_commit.set(true);

    assert_eq!(
        query_snapshot(&mut service),
        Err(NotificationError::PersistenceUnavailable)
    );
    assert_eq!(
        query_snapshot(&mut service),
        Err(NotificationError::RecoveryReadOnly)
    );
    assert_eq!(control.commit_attempts.get(), 1);
    assert_eq!(control.snapshot("A").as_ref(), Some(&original));
    {
        let events = diagnostics.events.borrow();
        assert!(events
            .iter()
            .any(|event| event.code == NotificationEventCode::StoreFailure
                && event.reason == Some(NotificationReasonCode::PersistenceUnavailable)));
        assert!(!events
            .iter()
            .any(|event| event.code == NotificationEventCode::MigrationApplied));
    }

    // The same legacy data can still migrate in a different profile.
    assert_eq!(
        query_active(&mut service, "B").len(),
        original.records().len()
    );
    let migrated = control.snapshot("B").unwrap();
    assert_eq!(migrated.schema_version(), NOTIFICATION_STORE_SCHEMA_VERSION);
    assert_eq!(migrated.generation(), original.generation() + 1);
    assert_eq!(migrated.records(), original.records());
    assert_eq!(control.snapshot("A"), Some(original));
}

#[test]
fn generation_exhaustion_never_reuses_a_revision_or_changes_the_snapshot() {
    let quota = StoreQuota::default();
    let mut store = TestStore::new(quota);
    store.inner.inject_snapshot(
        "A".into(),
        NotificationSnapshot::from_parts(NOTIFICATION_STORE_SCHEMA_VERSION, u64::MAX, Vec::new()),
    );
    let (mut service, _, _, store_control, _) =
        service_with(quota, PolicyFailureMode::Reject, store);
    assert!(query_active(&mut service, "A").is_empty());
    assert_eq!(
        service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::GenerationExhausted)
    );
    let snapshot = store_control.snapshot("A").unwrap();
    assert_eq!(snapshot.generation(), u64::MAX);
    assert!(snapshot.records().is_empty());

    let mut store = TestStore::new(quota);
    store.inner.inject_snapshot(
        "B".into(),
        NotificationSnapshot::from_parts(0, u64::MAX, Vec::new()),
    );
    let (mut service, _, _, store_control, _) =
        service_with(quota, PolicyFailureMode::Reject, store);
    assert_eq!(
        service.query(&caller("B"), NotificationQuery::default()),
        Err(NotificationError::GenerationExhausted)
    );
    assert_eq!(
        service.query(&caller("B"), NotificationQuery::default()),
        Err(NotificationError::RecoveryReadOnly)
    );
    let snapshot = store_control.snapshot("B").unwrap();
    assert_eq!(snapshot.schema_version(), 0);
    assert_eq!(snapshot.generation(), u64::MAX);
}

#[test]
fn capacity_never_evicts_unread_and_evicts_oldest_read_after_terminal_items() {
    let quota = StoreQuota {
        max_notifications_per_profile: 2,
        max_query_results: 2,
        ..StoreQuota::default()
    };
    let (mut service, _, clock, store_control, _) = make_service(quota);
    let first = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("first"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    clock.set(101);
    let second = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("second"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    clock.set(102);
    assert_eq!(
        service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("third"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::CapacityRejected)
    );
    assert_eq!(store_control.snapshot("A").unwrap().records().len(), 2);
    service.mark_read(&caller("A"), first).unwrap();
    clock.set(103);
    let third = service
        .publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("third"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new(),
            ),
        )
        .unwrap();
    assert_eq!(third.evicted, [first]);
    assert_eq!(
        service
            .query(
                &caller("A"),
                NotificationQuery {
                    limit: 2,
                    ..NotificationQuery::default()
                }
            )
            .unwrap()
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [third.id, second]
    );

    let (mut terminal_service, _, _, _, _) = make_service(quota);
    let acknowledged = publish(
        &mut terminal_service,
        "A",
        request(
            "app.notes",
            public_text("ack"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    terminal_service
        .acknowledge(&caller("A"), acknowledged)
        .unwrap();
    let _unread = publish(
        &mut terminal_service,
        "A",
        request(
            "app.notes",
            public_text("unread"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    let result = terminal_service
        .publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("new"),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new(),
            ),
        )
        .unwrap();
    assert_eq!(result.evicted, [acknowledged]);
}

fn notes_quota_request() -> PublishRequest<String> {
    request(
        "app.notes",
        public_text("a"),
        public_text("b"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    )
}

#[test]
fn group_byte_profile_and_query_quotas_are_bounded_and_report_rejection() {
    let group_quota = StoreQuota {
        max_groups_per_profile: 1,
        ..StoreQuota::default()
    };
    let (mut group_service, _, _, _, _) = make_service(group_quota);
    publish(
        &mut group_service,
        "A",
        request(
            "app.notes",
            public_text("a"),
            public_text("body"),
            Priority::Normal,
            None,
            Some(GroupingKey::new("group.a").unwrap()),
            Vec::new(),
        ),
    );
    assert_eq!(
        group_service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("b"),
                public_text("body"),
                Priority::Normal,
                None,
                Some(GroupingKey::new("group.b").unwrap()),
                Vec::new()
            )
        ),
        Err(NotificationError::CapacityRejected)
    );

    let item_quota = StoreQuota {
        max_notification_bytes: 95,
        ..StoreQuota::default()
    };
    let (mut item_service, _, _, _, _) = make_service(item_quota);
    assert_eq!(
        item_service.publish(&caller("A"), notes_quota_request()),
        Err(NotificationError::CapacityRejected)
    );

    let store_quota = StoreQuota {
        max_store_bytes_per_profile: 95,
        ..StoreQuota::default()
    };
    let (mut store_service, _, _, _, _) = make_service(store_quota);
    assert_eq!(
        store_service.publish(&caller("A"), notes_quota_request()),
        Err(NotificationError::CapacityRejected)
    );

    let action_quota = StoreQuota {
        max_actions_per_notification: 0,
        ..StoreQuota::default()
    };
    let (mut action_service, _, _, _, _) = make_service(action_quota);
    assert_eq!(
        action_service.publish(
            &caller("A"),
            request(
                "app.notes",
                public_text("a"),
                public_text("b"),
                Priority::Normal,
                None,
                None,
                vec![action("notes.open")]
            )
        ),
        Err(NotificationError::Validation(
            ValidationError::TooManyActions
        ))
    );

    let profile_quota = StoreQuota {
        max_profiles: 1,
        ..StoreQuota::default()
    };
    let (mut profile_service, _, _, _, _) = make_service(profile_quota);
    publish(&mut profile_service, "A", notes_quota_request());
    assert_eq!(
        profile_service.publish(
            &caller("B"),
            request(
                "app.notes",
                public_text("b"),
                public_text("b"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::CapacityRejected)
    );

    let result_quota = StoreQuota {
        max_query_results: 1,
        ..StoreQuota::default()
    };
    let (mut result_service, _, _, _, _) = make_service(result_quota);
    assert_eq!(
        result_service.query(
            &caller("A"),
            NotificationQuery {
                limit: 2,
                ..NotificationQuery::default()
            }
        ),
        Err(NotificationError::Validation(
            ValidationError::InvalidQueryLimit
        ))
    );
}

#[test]
fn total_store_bytes_are_bounded_without_eviction_across_profiles() {
    let quota = StoreQuota {
        max_total_store_bytes: 120,
        ..StoreQuota::default()
    };
    let (mut service, _, _, store_control, _) = make_service(quota);
    publish(&mut service, "A", notes_quota_request());
    assert_eq!(
        service.publish(
            &caller("B"),
            request(
                "app.notes",
                public_text("b"),
                public_text("b"),
                Priority::Normal,
                None,
                None,
                Vec::new()
            )
        ),
        Err(NotificationError::CapacityRejected)
    );
    assert!(store_control.snapshot("A").is_some());
    assert!(store_control.snapshot("B").is_none());
}

#[test]
fn total_byte_quota_allows_only_local_eviction_at_the_exact_limit() {
    let note = |body: &str| {
        request(
            "app.notes",
            public_text("title"),
            public_text(body),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        )
    };
    let single = snapshot_fixture(1, SnapshotGrouping::None, NOTIFICATION_STORE_SCHEMA_VERSION);
    let quota = StoreQuota {
        max_total_store_bytes: 2 * single.estimated_bytes(),
        ..StoreQuota::default()
    };
    let (mut service, _, _, store, _) = make_service(quota);
    let a = publish(&mut service, "A", note("body"));
    let b = publish(&mut service, "B", note("body"));
    service.mark_read(&caller("A"), a).unwrap();
    service.mark_read(&caller("B"), b).unwrap();
    let before_a = store.snapshot("A").unwrap();
    let before_b = store.snapshot("B").unwrap();
    assert_eq!(
        before_a.estimated_bytes() + before_b.estimated_bytes(),
        quota.max_total_store_bytes
    );
    let attempts = store.commit_attempts.get();

    // Even after evicting A's read item, one extra byte would require space from B.
    assert_eq!(
        service.publish(&caller("A"), note("extra")),
        Err(NotificationError::CapacityRejected)
    );
    assert_eq!(store.commit_attempts.get(), attempts);
    assert_eq!(store.snapshot("A").unwrap(), before_a);
    assert_eq!(store.snapshot("B").unwrap(), before_b);

    let replacement = service.publish(&caller("A"), note("next")).unwrap();
    assert_eq!(replacement.evicted, [a]);
    assert_eq!(store.commit_attempts.get(), attempts + 1);
    let after_a = store.snapshot("A").unwrap();
    assert_eq!(after_a.records().len(), 1);
    assert_eq!(after_a.records()[0].id(), replacement.id);
    assert_eq!(after_a.estimated_bytes(), before_a.estimated_bytes());
    assert_eq!(store.snapshot("B").unwrap(), before_b);
}

#[test]
fn diagnostics_sink_failure_does_not_change_publish_or_store_results() {
    let (mut service, _, _, store_control, diagnostics) = make_service(StoreQuota::default());
    diagnostics.fail.set(true);
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    assert_eq!(service.diagnostics_failures(), 3);
    assert_eq!(store_control.snapshot("A").unwrap().records()[0].id(), id);
    diagnostics.fail.set(false);
    service.mark_read(&caller("A"), id).unwrap();
    assert!(diagnostics
        .events
        .borrow()
        .iter()
        .any(|event| event.code == NotificationEventCode::DiagnosticsSinkFailure));
}

#[test]
fn diagnostics_events_are_rate_limited_to_a_bounded_window() {
    let (mut service, _, clock, _, diagnostics) = make_service(StoreQuota::default());
    for index in 0..70 {
        publish(
            &mut service,
            "A",
            request(
                "app.notes",
                public_text(&format!("title-{index}")),
                public_text("body"),
                Priority::Normal,
                None,
                None,
                Vec::new(),
            ),
        );
    }
    assert_eq!(
        diagnostics.events.borrow().len(),
        MAX_DIAGNOSTIC_EVENTS_PER_WINDOW as usize
    );
    clock.set(100 + DIAGNOSTIC_WINDOW_MILLIS);
    publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("next window"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        ),
    );
    assert!(diagnostics.events.borrow().iter().any(|event| {
        event.code == NotificationEventCode::DiagnosticsRateLimited
            && event.count == 12
            && event.profile_correlation == SafeProfileCorrelation::new([0; 16])
    }));
}

#[test]
fn failed_rate_limit_notice_is_retried_once_after_sink_recovery() {
    let (mut service, _, clock, store, diagnostics) = make_service(StoreQuota::default());
    // An invalid source produces one diagnostic per call without storing a notification.
    let invalid = request(
        "invalid",
        public_text("title"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    );
    let reject = |service: &mut TestService| {
        assert_eq!(
            service.publish(&caller("A"), invalid.clone()),
            Err(NotificationError::SourceRejected)
        );
    };
    for _ in 0..MAX_DIAGNOSTIC_EVENTS_PER_WINDOW + 3 {
        reject(&mut service);
    }
    assert_eq!(
        diagnostics.events.borrow().len(),
        MAX_DIAGNOSTIC_EVENTS_PER_WINDOW as usize
    );
    diagnostics.events.borrow_mut().clear();

    clock.set(100 + DIAGNOSTIC_WINDOW_MILLIS);
    diagnostics.fail.set(true);
    reject(&mut service);
    assert_eq!(service.diagnostics_failures(), 2);
    diagnostics.fail.set(false);
    reject(&mut service);
    reject(&mut service);

    let events = diagnostics.events.borrow();
    let reports: Vec<_> = events
        .iter()
        .map(|event| (event.code, event.count))
        .collect();
    assert_eq!(
        reports,
        [
            (NotificationEventCode::DiagnosticsSinkFailure, 1),
            (NotificationEventCode::DiagnosticsRateLimited, 3),
            (NotificationEventCode::PublishRejected, 1),
            (NotificationEventCode::PublishRejected, 1),
        ]
    );
    assert_eq!(
        events[1].profile_correlation,
        SafeProfileCorrelation::new([0; 16])
    );
    assert_eq!(
        events[1].reason,
        Some(NotificationReasonCode::CapacityExceeded)
    );
    assert_eq!(store.commit_attempts.get(), 0);
}

#[test]
fn generated_id_collision_preserves_snapshot_and_emits_no_publish_success() {
    struct RepeatedId;
    impl NotificationIdGenerator for RepeatedId {
        fn next_id(&mut self) -> Result<NotificationId, AdapterFailure> {
            Ok(NotificationId::new(1_u128.to_be_bytes()).unwrap())
        }
    }
    let quota = StoreQuota::default();
    let store = TestStore::new(quota);
    let control = store.control.clone();
    let diagnostics = DiagnosticsControl {
        events: Rc::new(RefCell::new(Vec::new())),
        fail: Rc::new(Cell::new(false)),
    };
    let mut service = NotificationService::new(
        MockAdapters(Shared::new()),
        store,
        FakeClock::new(100),
        RepeatedId,
        TestDiagnostics(diagnostics.clone()),
        quota,
        PolicyFailureMode::Reject,
    )
    .unwrap();
    let original = request(
        "app.notes",
        public_text("original"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    );
    service.publish(&caller("A"), original).unwrap();
    let before = control.snapshot("A").unwrap();
    let events = diagnostics.events.borrow().clone();
    let replacement = request(
        "app.notes",
        public_text("replacement"),
        public_text("other"),
        Priority::High,
        None,
        None,
        Vec::new(),
    );
    assert_eq!(
        service.publish(&caller("A"), replacement),
        Err(NotificationError::DuplicateNotificationId)
    );
    assert_eq!(control.snapshot("A").unwrap(), before);
    assert_eq!(*diagnostics.events.borrow(), events);
}

#[test]
fn failed_publish_preserves_eviction_candidate_until_retry_commits() {
    let quota = StoreQuota {
        max_notifications_per_profile: 2,
        max_query_results: 2,
        ..StoreQuota::default()
    };
    let (mut service, _, _, store, diagnostics) = make_service(quota);
    let note = |title: &str| {
        request(
            "app.notes",
            public_text(title),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        )
    };
    let read = publish(&mut service, "A", note("read"));
    let unread = publish(&mut service, "A", note("unread"));
    let caller = caller("A");
    service.mark_read(&caller, read).unwrap();
    let before = store.snapshot("A").unwrap();
    diagnostics.events.borrow_mut().clear();
    let events_for = |code| {
        diagnostics
            .events
            .borrow()
            .iter()
            .filter(|event| event.code == code)
            .map(|event| (event.notification_id, event.count))
            .collect::<Vec<_>>()
    };

    store.fail_next_commit.set(true);
    assert_eq!(
        service.publish(&caller, note("new")),
        Err(NotificationError::PersistenceUnavailable)
    );
    assert_eq!(store.snapshot("A").unwrap(), before);
    assert!(events_for(NotificationEventCode::Evicted).is_empty());
    assert!(events_for(NotificationEventCode::Published).is_empty());

    let retry = service.publish(&caller, note("new")).unwrap();
    assert_eq!(retry.evicted, [read]);
    let committed = store.snapshot("A").unwrap();
    assert_eq!(committed.generation(), before.generation() + 1);
    let ids: Vec<_> = committed
        .records()
        .iter()
        .map(|record| record.id())
        .collect();
    assert_eq!(ids, [unread, retry.id]);
    for code in [
        NotificationEventCode::Evicted,
        NotificationEventCode::Published,
    ] {
        assert_eq!(events_for(code), [(Some(retry.id), 1)]);
    }
}

#[test]
fn failed_expiry_cleanup_retries_atomically_and_emits_success_once() {
    let (mut service, _, clock, store, diagnostics) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            Some(Timestamp(110)),
            None,
            Vec::new(),
        ),
    );
    let before = store.snapshot("A").unwrap();
    diagnostics.events.borrow_mut().clear();
    clock.set(110);
    store.fail_next_commit.set(true);
    assert_eq!(
        service.cleanup_expired(&caller("A")),
        Err(NotificationError::PersistenceUnavailable)
    );
    assert_eq!(store.snapshot("A").unwrap(), before);
    assert!(!diagnostics
        .events
        .borrow()
        .iter()
        .any(|event| event.code == NotificationEventCode::Expired));
    assert_eq!(service.cleanup_expired(&caller("A")).unwrap().expired, [id]);
    let committed = store.snapshot("A").unwrap();
    assert_eq!(committed.generation(), before.generation() + 1);
    assert!(committed.records().is_empty());
    assert!(service
        .cleanup_expired(&caller("A"))
        .unwrap()
        .expired
        .is_empty());
    assert_eq!(store.snapshot("A").unwrap(), committed);
    let events = diagnostics.events.borrow();
    let expired: Vec<_> = events
        .iter()
        .filter(|event| event.code == NotificationEventCode::Expired)
        .collect();
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].count, 1);
}

#[test]
fn cleanup_batches_expired_ids_without_dropping_live_records() {
    let quota = StoreQuota {
        max_notifications_per_profile: MAX_CLEANUP_BATCH + 2,
        ..StoreQuota::default()
    };
    let (mut service, _, clock, store, _) = make_service(quota);
    let mut publish_until = |deadline| {
        let note = request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            Some(Timestamp(deadline)),
            None,
            Vec::new(),
        );
        publish(&mut service, "A", note)
    };
    // The live record must not consume a slot in the first cleanup batch.
    let mut expired = vec![publish_until(110)];
    let live = publish_until(111);
    expired.extend((0..MAX_CLEANUP_BATCH).map(|_| publish_until(110)));
    let attempts = store.commit_attempts.get();
    clock.set(110);

    let caller = caller("A");
    let (first, rest) = expired.split_at(MAX_CLEANUP_BATCH);
    assert_eq!(service.cleanup_expired(&caller).unwrap().expired, first);
    let pending = store.snapshot("A").unwrap();
    let ids: Vec<_> = pending.records().iter().map(|record| record.id()).collect();
    assert_eq!(ids, [live, rest[0]]);

    assert_eq!(service.cleanup_expired(&caller).unwrap().expired, rest);
    assert!(service.cleanup_expired(&caller).unwrap().expired.is_empty());
    assert_eq!(store.commit_attempts.get(), attempts + 2);
    let final_snapshot = store.snapshot("A").unwrap();
    assert_eq!(final_snapshot.records().len(), 1);
    assert_eq!(final_snapshot.records()[0].id(), live);
}

#[test]
fn dismissed_record_retries_do_not_commit_emit_or_reactivate_actions() {
    let (mut service, shared, _, store, diagnostics) = make_service(StoreQuota::default());
    let action_id = ActionId::new("notes.open").unwrap();
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![action("notes.open")],
        ),
    );
    service.dismiss(&caller("A"), id).unwrap();
    let before = store.snapshot("A").unwrap();
    let events = diagnostics.events.borrow().clone();
    store.fail_next_commit.set(true);
    assert_eq!(
        service.dismiss(&caller("A"), id),
        Ok(MutationOutcome::Unchanged)
    );
    assert_eq!(
        service.acknowledge(&caller("A"), id),
        Ok(MutationOutcome::Unchanged)
    );
    assert_eq!(
        service.mark_read(&caller("A"), id),
        Ok(MutationOutcome::Unchanged)
    );
    assert!(store.fail_next_commit.get());
    assert_eq!(
        service.activate_action(&caller("A"), id, &action_id),
        Err(NotificationError::Expired)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
    assert_eq!(store.snapshot("A").unwrap(), before);
    assert_eq!(*diagnostics.events.borrow(), events);
    assert!(query_active(&mut service, "A").is_empty());
}

fn assert_deferred_visibility(expires_at: u64, timeline: &[(u64, bool)]) {
    let (mut service, shared, clock, store, _) = make_service(StoreQuota::default());
    shared.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(Timestamp(110)));
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            Some(Timestamp(expires_at)),
            None,
            vec![action("notes.open")],
        ),
    );
    let action_id = ActionId::new("notes.open").unwrap();
    let mut expected_calls = 0;
    for &(now, visible) in timeline {
        clock.set(now);
        let active = query_active(&mut service, "A");
        let view = service.ui_view(&caller("A"), id, &locale());
        let resolution = service.activate_action(&caller("A"), id, &action_id);
        if visible {
            assert_eq!(active.len(), 1, "time {now}");
            assert_eq!(active[0].id, id);
            assert_eq!(view.unwrap().id, id);
            assert_eq!(
                resolution,
                Ok(ActionResolution {
                    notification_id: id,
                    action_id: action_id.clone(),
                    availability: ActionAvailability::Available,
                })
            );
            expected_calls += 1;
        } else {
            assert!(active.is_empty(), "time {now}");
            assert_eq!(view, Err(NotificationError::Expired));
            assert_eq!(resolution, Err(NotificationError::Expired));
        }
        assert_eq!(
            shared.0.borrow().action_provider_calls,
            expected_calls,
            "time {now}"
        );
    }
    assert_eq!(store.snapshot("A").unwrap().records().len(), 1);
    assert_eq!(service.cleanup_expired(&caller("A")).unwrap().expired, [id]);
}

#[test]
fn defer_at_expiry_never_becomes_visible_or_resolves_an_action() {
    assert_deferred_visibility(110, &[(109, false), (110, false), (111, false)]);
}

#[test]
fn deferred_notification_is_visible_and_actionable_only_from_release_until_expiry() {
    assert_deferred_visibility(120, &[(109, false), (110, true), (119, true), (120, false)]);
}

#[test]
fn repeated_payload_publish_has_fresh_ids_without_inferred_content_dedup() {
    let (mut service, _, _, store, diagnostics) = make_service(StoreQuota::default());
    let payload = request(
        "app.notes",
        public_text("same"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    );
    let first = service.publish(&caller("A"), payload.clone()).unwrap().id;
    let second = service.publish(&caller("A"), payload).unwrap().id;
    assert_ne!(first, second);
    let snapshot = store.snapshot("A").unwrap();
    assert_eq!(snapshot.records().len(), 2);
    assert_eq!(snapshot.generation(), 2);
    assert_eq!(
        diagnostics
            .events
            .borrow()
            .iter()
            .filter(|event| event.code == NotificationEventCode::Published)
            .count(),
        2
    );
}

#[test]
fn restored_snapshots_enforce_group_quota() {
    assert_snapshot_group_quota(NOTIFICATION_STORE_SCHEMA_VERSION);
}

#[test]
fn migrated_snapshots_enforce_group_quota() {
    assert_snapshot_group_quota(0);
}

fn assert_snapshot_group_quota(version: u16) {
    for groups in [1, 2] {
        let snapshot = snapshot_fixture(groups, SnapshotGrouping::Unique, version);
        let quota = StoreQuota {
            max_groups_per_profile: 1,
            ..StoreQuota::default()
        };
        let mut store = TestStore::new(quota);
        store.inner.inject_snapshot("A".into(), snapshot.clone());
        let (mut service, _, _, control, diagnostics) =
            service_with(quota, PolicyFailureMode::Reject, store);
        let result = service.query(&caller("A"), NotificationQuery::default());
        assert_eq!(
            control.commit_attempts.get(),
            if groups == 1 && version == 0 { 1 } else { 0 }
        );
        if groups == 1 {
            assert_eq!(result.unwrap().len(), 1);
            assert_eq!(
                control.snapshot("A").unwrap().schema_version(),
                NOTIFICATION_STORE_SCHEMA_VERSION
            );
        } else {
            assert_eq!(
                result,
                Err(NotificationError::CorruptState),
                "schema {version}"
            );
            assert_eq!(
                service.query(&caller("A"), NotificationQuery::default()),
                Err(NotificationError::RecoveryReadOnly)
            );
            assert_eq!(control.snapshot("A").unwrap(), snapshot);
            let events = diagnostics.events.borrow();
            assert!(events
                .iter()
                .any(|event| event.code == NotificationEventCode::StoreRecovered));
            assert!(!events
                .iter()
                .any(|event| event.code == NotificationEventCode::MigrationApplied));
        }
    }
}

struct SnapshotAllocationProbe;

thread_local! {
    static SNAPSHOT_TRACK: Cell<bool> = const { Cell::new(false) };
    static SNAPSHOT_ALLOC_COUNT: Cell<usize> = const { Cell::new(0) };
    static SNAPSHOT_ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

fn record_snapshot_allocation(bytes: usize) {
    if SNAPSHOT_TRACK
        .try_with(|tracking| tracking.get())
        .unwrap_or(false)
    {
        let _ = SNAPSHOT_ALLOC_COUNT.try_with(|count| {
            count.set(count.get().saturating_add(1));
        });
        let _ = SNAPSHOT_ALLOC_BYTES.try_with(|total| {
            total.set(total.get().saturating_add(bytes));
        });
    }
}

unsafe impl std::alloc::GlobalAlloc for SnapshotAllocationProbe {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        record_snapshot_allocation(layout.size());
        unsafe { std::alloc::System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(
        &self,
        pointer: *mut u8,
        layout: std::alloc::Layout,
        new_size: usize,
    ) -> *mut u8 {
        record_snapshot_allocation(new_size);
        unsafe { std::alloc::System.realloc(pointer, layout, new_size) }
    }
}

#[global_allocator]
static SNAPSHOT_ALLOCATOR: SnapshotAllocationProbe = SnapshotAllocationProbe;

struct MoveOnlySnapshotStore(Option<NotificationSnapshot<String>>);

impl NotificationPersistence<String, String> for MoveOnlySnapshotStore {
    fn load(&mut self, _: &String) -> Result<StoreLoad<String>, PersistenceError> {
        Ok(self
            .0
            .take()
            .map(StoreLoad::Snapshot)
            .unwrap_or(StoreLoad::Empty))
    }

    fn commit_atomic(
        &mut self,
        _: &String,
        _: u64,
        _: NotificationSnapshot<String>,
    ) -> Result<(), PersistenceError> {
        panic!("invalid snapshot must never commit")
    }

    fn usage(&self) -> StoreUsage {
        StoreUsage::default()
    }
}

#[derive(Clone, Copy)]
enum SnapshotGrouping {
    None,
    Shared,
    Unique,
}

fn snapshot_fixture(
    count: usize,
    grouping: SnapshotGrouping,
    schema_version: u16,
) -> NotificationSnapshot<String> {
    let (mut seed, _, _, store, _) = make_service(StoreQuota::default());
    for index in 0..count {
        let grouping_key = match grouping {
            SnapshotGrouping::None => None,
            SnapshotGrouping::Shared => Some(GroupingKey::new("shared").unwrap()),
            SnapshotGrouping::Unique => Some(GroupingKey::new(format!("group-{index}")).unwrap()),
        };
        publish(
            &mut seed,
            "A",
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                None,
                grouping_key,
                Vec::new(),
            ),
        );
    }
    let seeded = store.snapshot("A").unwrap();
    NotificationSnapshot::from_parts(
        schema_version,
        seeded.generation(),
        seeded.records().to_vec(),
    )
}

fn query_snapshot(
    service: &mut TestService,
) -> Result<Vec<NotificationSummary>, NotificationError> {
    service.query(
        &caller("A"),
        NotificationQuery {
            limit: 1,
            ..NotificationQuery::default()
        },
    )
}

fn assert_snapshot_rejected_without_commit(
    snapshot: NotificationSnapshot<String>,
    quota: StoreQuota,
) {
    let original = snapshot.clone();
    let mut store = TestStore::new(quota);
    store.inner.inject_snapshot("A".into(), snapshot);
    let (mut service, _, _, control, diagnostics) =
        service_with(quota, PolicyFailureMode::Reject, store);

    assert_eq!(
        query_snapshot(&mut service),
        Err(NotificationError::CorruptState)
    );
    assert_eq!(control.snapshot("A"), Some(original.clone()));
    assert_eq!(control.commit_attempts.get(), 0);
    assert_eq!(
        query_snapshot(&mut service),
        Err(NotificationError::RecoveryReadOnly)
    );
    assert_eq!(control.snapshot("A"), Some(original));
    assert_eq!(control.commit_attempts.get(), 0);

    let events = diagnostics.events.borrow();
    assert!(events
        .iter()
        .any(|event| event.code == NotificationEventCode::StoreRecovered));
    assert!(!events
        .iter()
        .any(|event| event.code == NotificationEventCode::MigrationApplied));
}

fn assert_snapshot_accepted_with_expected_migration(
    snapshot: NotificationSnapshot<String>,
    quota: StoreQuota,
) {
    let original_version = snapshot.schema_version();
    let original_generation = snapshot.generation();
    let original_records = snapshot.records().to_vec();
    let (mut service, _, _, control, diagnostics) =
        service_with(quota, PolicyFailureMode::Reject, {
            let mut store = TestStore::new(quota);
            store.inner.inject_snapshot("A".into(), snapshot.clone());
            store
        });

    assert!(query_snapshot(&mut service).is_ok());
    if original_version == NOTIFICATION_STORE_SCHEMA_VERSION {
        assert_eq!(control.snapshot("A"), Some(snapshot));
        assert_eq!(control.commit_attempts.get(), 0);
    } else {
        assert_eq!(original_version, 0);
        assert_eq!(
            control.snapshot("A"),
            Some(NotificationSnapshot::from_parts(
                NOTIFICATION_STORE_SCHEMA_VERSION,
                original_generation + 1,
                original_records,
            ))
        );
        assert_eq!(control.commit_attempts.get(), 1);
    }

    let migration_events = diagnostics
        .events
        .borrow()
        .iter()
        .filter(|event| event.code == NotificationEventCode::MigrationApplied)
        .count();
    assert_eq!(
        migration_events,
        if original_version == NOTIFICATION_STORE_SCHEMA_VERSION {
            0
        } else {
            1
        }
    );
}

fn rejected_snapshot_allocation_profile(
    snapshot: NotificationSnapshot<String>,
    quota: StoreQuota,
) -> (usize, usize) {
    let mut service = NotificationService::new(
        MockAdapters(Shared::new()),
        MoveOnlySnapshotStore(Some(snapshot)),
        FakeClock::new(100),
        SequenceIds::increasing(1000),
        NullNotificationDiagnostics,
        quota,
        PolicyFailureMode::Reject,
    )
    .unwrap();

    SNAPSHOT_ALLOC_COUNT.with(|count| count.set(0));
    SNAPSHOT_ALLOC_BYTES.with(|total| total.set(0));
    SNAPSHOT_TRACK.with(|tracking| tracking.set(true));
    let result = service.query(
        &caller("A"),
        NotificationQuery {
            limit: 1,
            ..NotificationQuery::default()
        },
    );
    SNAPSHOT_TRACK.with(|tracking| tracking.set(false));

    assert_eq!(result, Err(NotificationError::CorruptState));
    let count = SNAPSHOT_ALLOC_COUNT.with(|value| value.get());
    let bytes = SNAPSHOT_ALLOC_BYTES.with(|value| value.get());
    (count, bytes)
}

#[test]
fn restored_and_migrated_snapshots_enforce_item_count_and_byte_boundaries() {
    let current = snapshot_fixture(
        2,
        SnapshotGrouping::Shared,
        NOTIFICATION_STORE_SCHEMA_VERSION,
    );
    let record_bytes = current.estimated_bytes();
    let records = current.records().to_vec();

    for schema_version in [NOTIFICATION_STORE_SCHEMA_VERSION, 0] {
        let snapshot =
            NotificationSnapshot::from_parts(schema_version, current.generation(), records.clone());
        let at_limit = StoreQuota {
            max_notifications_per_profile: 2,
            max_query_results: 2,
            max_store_bytes_per_profile: record_bytes,
            max_groups_per_profile: 1,
            ..StoreQuota::default()
        };
        assert_snapshot_accepted_with_expected_migration(snapshot.clone(), at_limit);

        let item_over = StoreQuota {
            max_notifications_per_profile: 1,
            max_query_results: 1,
            ..at_limit
        };
        assert_snapshot_rejected_without_commit(snapshot.clone(), item_over);

        let bytes_over = StoreQuota {
            max_store_bytes_per_profile: record_bytes - 1,
            ..at_limit
        };
        assert_snapshot_rejected_without_commit(snapshot, bytes_over);
    }
}

#[test]
fn restored_and_migrated_snapshots_reject_duplicate_ids_and_oversized_records() {
    let base = snapshot_fixture(
        1,
        SnapshotGrouping::Shared,
        NOTIFICATION_STORE_SCHEMA_VERSION,
    );
    let record = base.records()[0].clone();

    for schema_version in [NOTIFICATION_STORE_SCHEMA_VERSION, 0] {
        let duplicate = NotificationSnapshot::from_parts(
            schema_version,
            base.generation(),
            vec![record.clone(), record.clone()],
        );
        assert_snapshot_rejected_without_commit(duplicate, StoreQuota::default());

        let record_too_large = NotificationSnapshot::from_parts(
            schema_version,
            base.generation(),
            vec![record.clone()],
        );
        let quota = StoreQuota {
            max_notification_bytes: 1,
            ..StoreQuota::default()
        };
        assert_snapshot_rejected_without_commit(record_too_large, quota);
    }
}

#[test]
fn restored_and_migrated_group_quota_counts_unique_keys_and_ignores_missing_keys() {
    for schema_version in [NOTIFICATION_STORE_SCHEMA_VERSION, 0] {
        let quota = StoreQuota {
            max_notifications_per_profile: 2,
            max_query_results: 2,
            max_groups_per_profile: 1,
            ..StoreQuota::default()
        };
        let repeated_group = snapshot_fixture(2, SnapshotGrouping::Shared, schema_version);
        assert_snapshot_accepted_with_expected_migration(repeated_group, quota);

        let without_groups = snapshot_fixture(2, SnapshotGrouping::None, schema_version);
        assert_snapshot_accepted_with_expected_migration(without_groups, quota);
    }
}

fn grouped_allocation_fixtures() -> [NotificationSnapshot<String>; 2] {
    use std::sync::LazyLock;

    // Share only the immutable inputs. Each test owns its copies before tracking starts.
    static FIXTURES: LazyLock<[NotificationSnapshot<String>; 2]> = LazyLock::new(|| {
        [SnapshotGrouping::Unique, SnapshotGrouping::None]
            .map(|grouping| snapshot_fixture(128, grouping, NOTIFICATION_STORE_SCHEMA_VERSION))
    });
    FIXTURES.clone()
}

#[test]
fn item_quota_rejects_before_group_workspace_allocation() {
    let [grouped, without_groups] = grouped_allocation_fixtures();
    let quota = StoreQuota {
        max_notifications_per_profile: 127,
        max_groups_per_profile: 128,
        ..StoreQuota::default()
    };

    let grouped_profile = rejected_snapshot_allocation_profile(grouped, quota);
    let no_group_profile = rejected_snapshot_allocation_profile(without_groups, quota);
    assert_eq!(
        grouped_profile, no_group_profile,
        "item-limit rejection allocated group workspace: grouped={grouped_profile:?}, no-groups={no_group_profile:?}"
    );
}

#[test]
fn profile_byte_quota_rejects_before_group_workspace_allocation() {
    let [grouped, without_groups] = grouped_allocation_fixtures();
    let byte_limit = without_groups.estimated_bytes() - 1;
    assert!(grouped.estimated_bytes() > byte_limit);

    let quota = StoreQuota {
        max_notifications_per_profile: 128,
        max_groups_per_profile: 128,
        max_store_bytes_per_profile: byte_limit,
        ..StoreQuota::default()
    };

    let grouped_profile = rejected_snapshot_allocation_profile(grouped, quota);
    let no_group_profile = rejected_snapshot_allocation_profile(without_groups, quota);
    assert_eq!(
        grouped_profile, no_group_profile,
        "profile-byte rejection allocated group workspace: grouped={grouped_profile:?}, no-groups={no_group_profile:?}"
    );
}

// ---- 0.2-M14.03 to M14.06 host gap coverage ----

fn plain_request(title: &str) -> PublishRequest<String> {
    request(
        "app.notes",
        public_text(title),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        Vec::new(),
    )
}

fn correlation(profile: &str) -> SafeProfileCorrelation {
    MockAdapters(Shared::new()).profile_correlation(&profile.to_owned())
}

#[test]
fn m14_03_cleanup_in_one_profile_never_touches_another_profile() {
    let (mut service, _, clock, store, _) = make_service(StoreQuota::default());
    let expiring = |title: &str| {
        request(
            "app.notes",
            public_text(title),
            public_text("body"),
            Priority::Normal,
            Some(Timestamp(150)),
            None,
            Vec::new(),
        )
    };
    let in_a = publish(&mut service, "A", expiring("a"));
    let in_b = publish(&mut service, "B", expiring("b"));
    // Both records share one source; filtering by it still returns only the
    // caller's own profile.
    let shared_source = || NotificationQuery {
        source: Some("app.notes".to_owned()),
        ..NotificationQuery::default()
    };
    let ids =
        |items: Vec<NotificationSummary>| items.iter().map(|item| item.id).collect::<Vec<_>>();
    assert_eq!(
        ids(service.query(&caller("B"), shared_source()).unwrap()),
        [in_b]
    );
    assert_eq!(
        ids(service.query(&caller("A"), shared_source()).unwrap()),
        [in_a]
    );
    let before_a = store.snapshot("A").unwrap();
    clock.set(150);
    assert_eq!(
        service.cleanup_expired(&caller("B")).unwrap().expired,
        [in_b]
    );
    assert_eq!(store.snapshot("A").unwrap(), before_a);
    assert_eq!(
        service.cleanup_expired(&caller("A")).unwrap().expired,
        [in_a]
    );
}

#[test]
fn m14_03_capacity_and_eviction_stay_inside_the_publishing_profile() {
    let quota = StoreQuota {
        max_notifications_per_profile: 1,
        max_query_results: 1,
        ..StoreQuota::default()
    };
    let (mut service, _, _, store, _) = make_service(quota);
    let in_a = publish(&mut service, "A", plain_request("a"));
    service.mark_read(&caller("A"), in_a).unwrap();
    let before_a = store.snapshot("A").unwrap();
    let first_b = publish(&mut service, "B", plain_request("b1"));
    assert_eq!(
        service.publish(&caller("B"), plain_request("b2")),
        Err(NotificationError::CapacityRejected)
    );
    service.mark_read(&caller("B"), first_b).unwrap();
    let outcome = service.publish(&caller("B"), plain_request("b3")).unwrap();
    assert_eq!(outcome.evicted, [first_b]);
    assert_eq!(store.snapshot("A").unwrap(), before_a);
}

#[test]
fn m14_03_unresolved_profile_fails_closed_before_any_store_or_policy_access() {
    let (mut service, shared, _, store, _) = make_service(StoreQuota::default());
    let id = publish(&mut service, "A", plain_request("a"));
    let attempts = store.commit_attempts.get();
    let loads = store.load_attempts.get();
    let nobody = caller("");
    let open = ActionId::new("notes.open").unwrap();
    let unavailable = |result: Result<(), NotificationError>| {
        assert_eq!(result, Err(NotificationError::ProfileUnavailable));
    };
    unavailable(service.publish(&nobody, plain_request("x")).map(drop));
    unavailable(
        service
            .query(&nobody, NotificationQuery::default())
            .map(drop),
    );
    unavailable(service.mark_read(&nobody, id).map(drop));
    unavailable(service.acknowledge(&nobody, id).map(drop));
    unavailable(service.dismiss(&nobody, id).map(drop));
    unavailable(service.export(&nobody, id).map(drop));
    unavailable(service.ui_view(&nobody, id, &locale()).map(drop));
    unavailable(service.activate_action(&nobody, id, &open).map(drop));
    unavailable(service.cleanup_expired(&nobody).map(drop));
    assert_eq!(store.commit_attempts.get(), attempts);
    assert_eq!(store.load_attempts.get(), loads);
    assert_eq!(shared.0.borrow().policy_calls.len(), 1);
    assert!(store.snapshot("").is_none());
}

#[test]
fn m14_03_recovery_and_diagnostics_stay_scoped_to_their_profile() {
    let quota = StoreQuota::default();
    let mut store = TestStore::new(quota);
    store
        .inner
        .inject_corruption("A".into(), CorruptionCode::IntegrityFailure);
    let (mut service, _, _, _, diagnostics) = service_with(quota, PolicyFailureMode::Reject, store);
    assert_eq!(
        service.query(&caller("A"), NotificationQuery::default()),
        Err(NotificationError::CorruptState)
    );
    diagnostics.events.borrow_mut().clear();

    let id = publish(&mut service, "B", plain_request("b"));
    assert_eq!(query_active(&mut service, "B")[0].id, id);
    service.dismiss(&caller("B"), id).unwrap();
    let events = diagnostics.events.borrow();
    assert!(!events.is_empty());
    assert!(events
        .iter()
        .all(|event| event.profile_correlation == correlation("B")));
    drop(events);
    assert_eq!(
        service.query(&caller("A"), NotificationQuery::default()),
        Err(NotificationError::RecoveryReadOnly)
    );
}

fn sensitive_label(secret: &str) -> LocalizedMessage {
    LocalizedMessage::new(
        MessageId::new("notify.test.action").unwrap(),
        vec![LocalizedArgument::new(
            "account",
            ArgumentValue::Text(secret.into()),
            Sensitivity::Personal,
        )
        .unwrap()],
    )
    .unwrap()
}

#[test]
fn m14_04_sensitive_attribution_and_action_labels_stay_redacted_for_privileged_viewers() {
    let (mut service, shared, _, store, diagnostics) = make_service(StoreQuota::default());
    let secret = "label-secret-7";
    {
        let mut state = shared.0.borrow_mut();
        state.attribution_sensitivity = Sensitivity::Sensitive;
        state.view_sensitive = true;
    }
    let labelled = ActionDescriptor::new(
        ActionId::new("notes.open").unwrap(),
        Some(sensitive_label(secret)),
        Vec::new(),
    )
    .unwrap();
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![labelled],
        ),
    );
    let stored = store.snapshot("A").unwrap().records()[0].clone();
    assert_eq!(
        stored.source().attribution(),
        &NotificationContent::Redacted
    );
    let label = stored.actions()[0].label().unwrap();
    assert_eq!(label.arguments()[0].value(), &ArgumentValue::Redacted);

    let queried = &query_active(&mut service, "A")[0];
    assert_eq!(queried.source_attribution, NotificationContent::Redacted);
    assert_eq!(queried.actions, stored.actions());
    let exported = service.export(&caller("A"), id).unwrap();
    assert_eq!(exported.source_attribution, NotificationContent::Redacted);
    assert_eq!(exported.actions, stored.actions());
    let view = service.ui_view(&caller("A"), id, &locale()).unwrap();
    assert_eq!(view.source_attribution, "redacted@ja-JP");
    let rendered_label = view.actions[0].label.as_deref().unwrap();
    assert!(rendered_label.contains("account=<redacted>"));
    for text in [
        format!("{:?}", store.snapshot("A")),
        format!("{view:?}"),
        format!("{:?}", diagnostics.events.borrow()),
    ] {
        assert!(!text.contains(secret));
    }
}

#[test]
fn m14_04_persistence_policy_may_add_redaction_to_public_values() {
    let (mut service, shared, _, store, diagnostics) = make_service(StoreQuota::default());
    shared.0.borrow_mut().redact_boundary = Some(RedactionBoundary::Persistence);
    let open = ActionDescriptor::new(
        ActionId::new("notes.open").unwrap(),
        None,
        vec![ActionParameter::new("page", ActionValue::Unsigned(3), Sensitivity::Public).unwrap()],
    )
    .unwrap();
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![open],
        ),
    );
    let stored = store.snapshot("A").unwrap().records()[0].clone();
    assert_eq!(stored.title(), &NotificationContent::Redacted);
    assert_eq!(stored.body(), &NotificationContent::Redacted);
    assert_eq!(
        stored.actions()[0].parameters()[0].value(),
        &ActionValue::Redacted
    );
    shared.0.borrow_mut().redact_boundary = None;
    shared.0.borrow_mut().view_sensitive = true;
    assert_eq!(
        service.export(&caller("A"), id).unwrap().body,
        NotificationContent::Redacted
    );
    assert!(diagnostics.events.borrow().iter().any(|event| {
        event.code == NotificationEventCode::Redacted && event.notification_id == Some(id)
    }));
}

fn assert_activation_denial_is_recorded_as(
    denied: NotificationOperation,
    expected: NotificationEventCode,
    other: NotificationEventCode,
) {
    let (mut service, shared, _, _, diagnostics) = make_service(StoreQuota::default());
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![action("notes.open")],
        ),
    );
    let open = ActionId::new("notes.open").unwrap();
    diagnostics.events.borrow_mut().clear();
    shared.0.borrow_mut().denied = vec![denied];
    let response = match denied {
        NotificationOperation::Read => NotificationError::NotFound,
        _ => NotificationError::PermissionDenied,
    };
    assert_eq!(
        service.activate_action(&caller("A"), id, &open),
        Err(response)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
    let events = diagnostics.events.borrow().clone();
    let denial = |code| {
        events.iter().any(|event: &NotificationDiagnosticEvent| {
            event.code == code
                && event.notification_id == Some(id)
                && event.reason == Some(NotificationReasonCode::PermissionDenied)
        })
    };
    assert!(denial(expected), "{denied:?}: {events:?}");
    assert!(!denial(other), "{denied:?}: {events:?}");
    shared.0.borrow_mut().denied.clear();
    assert!(service.activate_action(&caller("A"), id, &open).is_ok());
    assert_eq!(shared.0.borrow().action_provider_calls, 1);
}

#[test]
fn m14_05_action_activation_does_not_expose_unreadable_notification_state() {
    let (mut service, shared, clock, _, _) = make_service(StoreQuota::default());
    let publish_record = |service: &mut _| {
        publish(
            service,
            "A",
            request(
                "app.notes",
                public_text("title"),
                public_text("body"),
                Priority::Normal,
                Some(Timestamp(200)),
                None,
                vec![action("notes.open")],
            ),
        )
    };
    let active = publish_record(&mut service);
    let dismissed = publish_record(&mut service);
    service.dismiss(&caller("A"), dismissed).unwrap();
    let missing = NotificationId::new([0xff; MAX_NOTIFICATION_ID_BYTES]).unwrap();
    let open = ActionId::new("notes.open").unwrap();
    let no_action = ActionId::new("notes.missing").unwrap();
    shared.0.borrow_mut().denied = vec![NotificationOperation::Read];
    for (id, action_id) in [
        (active, &open),
        (active, &no_action),
        (dismissed, &open),
        (missing, &open),
    ] {
        assert_eq!(
            service.activate_action(&caller("A"), id, action_id),
            Err(NotificationError::NotFound)
        );
    }
    clock.set(201);
    assert_eq!(
        service.activate_action(&caller("A"), active, &open),
        Err(NotificationError::NotFound)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
}

#[test]
fn m14_05_activation_requires_current_read_and_records_it_as_a_capability_denial() {
    assert_activation_denial_is_recorded_as(
        NotificationOperation::Read,
        NotificationEventCode::CapabilityDenied,
        NotificationEventCode::ActionDenied,
    );
}

#[test]
fn m14_05_missing_resolve_action_is_recorded_as_an_action_denial() {
    assert_activation_denial_is_recorded_as(
        NotificationOperation::ResolveAction,
        NotificationEventCode::ActionDenied,
        NotificationEventCode::CapabilityDenied,
    );
}

#[test]
fn m14_05_provider_sees_only_the_stored_descriptor_and_its_failure_fails_closed() {
    let (mut service, shared, _, _, diagnostics) = make_service(StoreQuota::default());
    let secret = "param-secret-9";
    shared.0.borrow_mut().view_sensitive = true;
    let open = ActionDescriptor::new(
        ActionId::new("notes.open").unwrap(),
        None,
        vec![ActionParameter::new(
            "token",
            ActionValue::Text(secret.into()),
            Sensitivity::Secret,
        )
        .unwrap()],
    )
    .unwrap();
    let id = publish(
        &mut service,
        "A",
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![open],
        ),
    );
    let open_id = ActionId::new("notes.open").unwrap();
    shared.0.borrow_mut().action_provider_error = true;
    assert_eq!(
        service.activate_action(&caller("A"), id, &open_id),
        Err(NotificationError::ActionUnavailable)
    );
    assert!(diagnostics.events.borrow().iter().any(|event| {
        event.code == NotificationEventCode::ActionDenied
            && event.reason == Some(NotificationReasonCode::ActionUnavailable)
    }));
    shared.0.borrow_mut().action_provider_error = false;
    assert!(service.activate_action(&caller("A"), id, &open_id).is_ok());
    let seen = shared.0.borrow().resolved_descriptors.clone();
    assert_eq!(seen.len(), 2);
    for descriptor in &seen {
        assert_eq!(descriptor.parameters()[0].value(), &ActionValue::Redacted);
    }
    assert!(!format!("{seen:?}{:?}", diagnostics.events.borrow()).contains(secret));
}

#[test]
fn m14_05_acknowledged_and_suppressed_notifications_resolve_no_action() {
    let (mut service, shared, _, _, _) = make_service(StoreQuota::default());
    let with_action = || {
        request(
            "app.notes",
            public_text("title"),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            vec![action("notes.open")],
        )
    };
    let open = ActionId::new("notes.open").unwrap();
    let acknowledged = publish(&mut service, "A", with_action());
    service.acknowledge(&caller("A"), acknowledged).unwrap();
    shared.0.borrow_mut().policy = Ok(PolicyDecision::SuppressWithRetention(Timestamp(500)));
    let suppressed = publish(&mut service, "A", with_action());
    for id in [acknowledged, suppressed] {
        assert_eq!(
            service.activate_action(&caller("A"), id, &open),
            Err(NotificationError::Expired)
        );
    }
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
}

#[test]
fn m14_06_rejected_or_non_future_policy_decisions_publish_nothing() {
    let (mut service, shared, _, store, _) = make_service(StoreQuota::default());
    let cases = [
        (
            PolicyDecision::Reject(PolicyReason::QuietMode),
            PolicyReason::QuietMode,
        ),
        (
            PolicyDecision::Reject(PolicyReason::FocusMode),
            PolicyReason::FocusMode,
        ),
        (
            PolicyDecision::DeferUntil(Timestamp(100)),
            PolicyReason::InvalidDecision,
        ),
        (
            PolicyDecision::DeferUntil(Timestamp(99)),
            PolicyReason::InvalidDecision,
        ),
        (
            PolicyDecision::SuppressWithRetention(Timestamp(100)),
            PolicyReason::InvalidDecision,
        ),
        (
            PolicyDecision::SuppressWithRetention(Timestamp(0)),
            PolicyReason::InvalidDecision,
        ),
    ];
    for (decision, reason) in cases {
        shared.0.borrow_mut().policy = Ok(decision);
        assert_eq!(
            service.publish(&caller("A"), plain_request("quiet")),
            Err(NotificationError::PolicyRejected(reason)),
            "{decision:?}"
        );
    }
    assert_eq!(store.commit_attempts.get(), 0);
    assert!(store.snapshot("A").is_none());
    shared.0.borrow_mut().policy = Ok(PolicyDecision::Permit);
    let first = publish(&mut service, "A", plain_request("allowed"));
    assert_eq!(first, NotificationId::new(1_u128.to_be_bytes()).unwrap());
}

#[test]
fn m14_06_policy_sees_verified_inputs_once_per_accepted_publish_attempt() {
    let (mut service, shared, clock, _, _) = make_service(StoreQuota::default());
    clock.set(240);
    let urgent = PublishRequest::new(
        "service.backup".to_owned(),
        public_text("backup"),
        public_text("body"),
        Priority::Urgent,
        Severity::Critical,
        None,
        None,
        vec![action("backup.open")],
    )
    .unwrap();
    let id = publish(&mut service, "A", urgent);
    shared.0.borrow_mut().denied = vec![NotificationOperation::Publish];
    assert!(service
        .publish(&caller("A"), plain_request("denied"))
        .is_err());
    shared.0.borrow_mut().denied.clear();
    query_active(&mut service, "A");
    service
        .activate_action(&caller("A"), id, &ActionId::new("backup.open").unwrap())
        .unwrap();
    service.mark_read(&caller("A"), id).unwrap();
    assert_eq!(
        shared.0.borrow().policy_calls,
        [(
            "service.backup".to_owned(),
            Priority::Urgent,
            Severity::Critical,
            Timestamp(240)
        )]
    );
}

fn run_policy_script() -> (
    Vec<NotificationSnapshot<String>>,
    Vec<NotificationDiagnosticEvent>,
    Vec<Vec<NotificationSummary>>,
) {
    let (mut service, shared, clock, store, diagnostics) = make_service(StoreQuota::default());
    let decisions = [
        Ok(PolicyDecision::Permit),
        Ok(PolicyDecision::DeferUntil(Timestamp(130))),
        Ok(PolicyDecision::SuppressWithRetention(Timestamp(140))),
        Err(AdapterFailure::Unavailable),
        Ok(PolicyDecision::Reject(PolicyReason::FocusMode)),
        Ok(PolicyDecision::Permit),
    ];
    let mut snapshots = Vec::new();
    let mut views = Vec::new();
    for (step, decision) in decisions.into_iter().enumerate() {
        clock.set(100 + step as u64 * 10);
        shared.0.borrow_mut().policy = decision;
        let _ = service.publish(&caller("A"), plain_request(&format!("n{step}")));
        snapshots.push(store.snapshot("A").unwrap());
        views.push(query_active(&mut service, "A"));
    }
    clock.set(200);
    service.cleanup_expired(&caller("A")).unwrap();
    snapshots.push(store.snapshot("A").unwrap());
    views.push(query_active(&mut service, "A"));
    let events = diagnostics.events.borrow().clone();
    (snapshots, events, views)
}

#[test]
fn m14_06_identical_policy_inputs_produce_identical_state_views_and_events() {
    let first = run_policy_script();
    assert_eq!(first, run_policy_script());
    let (_, _, views) = first;
    let visible = |step: usize| views[step].len();
    // t=100 permit, t=110 defer to 130, t=120 suppress, t=130 provider
    // unavailable (rejected) while the deferred item is released, t=140 focus
    // rejection, t=150 permit.
    assert_eq!([0, 1, 2, 3, 4, 5].map(visible), [1, 1, 1, 2, 2, 3]);
    assert_eq!(views[6].len(), 3);
}

#[test]
fn m14_06_released_deferred_item_keeps_publish_time_order_and_delivery_state() {
    let (mut service, shared, clock, _, _) = make_service(StoreQuota::default());
    shared.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(Timestamp(200)));
    let deferred = publish(&mut service, "A", plain_request("early"));
    clock.set(150);
    shared.0.borrow_mut().policy = Ok(PolicyDecision::Permit);
    let immediate = publish(&mut service, "A", plain_request("later"));
    clock.set(200);
    let listed = query_active(&mut service, "A");
    assert_eq!(
        listed.iter().map(|item| item.id).collect::<Vec<_>>(),
        [immediate, deferred]
    );
    assert_eq!(listed[1].created_at, Timestamp(100));
    assert_eq!(
        listed[1].delivery,
        DeliveryState::Deferred {
            until: Timestamp(200)
        }
    );
}

#[test]
fn notification_service_restores_read_and_dismissed_states_in_a_fresh_instance() {
    let quota = StoreQuota::default();
    let (mut service, _, _, store, _) = make_service(quota);
    let make_notice = |title| {
        request(
            "app.notes",
            public_text(title),
            public_text("body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        )
    };
    let read = publish(&mut service, "A", make_notice("read"));
    let dismissed = publish(&mut service, "A", make_notice("dismissed"));
    let other = publish(&mut service, "B", make_notice("other profile"));
    service.mark_read(&caller("A"), read).unwrap();
    service.dismiss(&caller("A"), dismissed).unwrap();
    let before_a = store.snapshot("A").unwrap();
    let before_b = store.snapshot("B").unwrap();
    drop(service);

    // Rebuild the Host service from snapshots captured at successful commits.
    // The production persistence adapter is outside this reference test.
    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), before_a.clone());
    persistence
        .inner
        .inject_snapshot("B".into(), before_b.clone());
    let (mut reopened, _, _, after, diagnostics) = service_with_ids(
        quota,
        PolicyFailureMode::Reject,
        persistence,
        SequenceIds::increasing(10),
    );
    let active = query_active(&mut reopened, "A");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, read);
    assert_eq!(active[0].read_state, ReadState::Read);
    let dismissed_rows = reopened
        .query(
            &caller("A"),
            NotificationQuery {
                limit: 10,
                lifecycle: Some(LifecycleState::Dismissed),
                ..NotificationQuery::default()
            },
        )
        .unwrap();
    assert_eq!(dismissed_rows.len(), 1);
    assert_eq!(dismissed_rows[0].id, dismissed);
    assert_eq!(dismissed_rows[0].read_state, ReadState::Read);
    assert_eq!(query_active(&mut reopened, "B")[0].id, other);
    assert_eq!(after.snapshot("A"), Some(before_a));
    assert_eq!(after.snapshot("B"), Some(before_b.clone()));
    assert_eq!(after.commit_attempts.get(), 0);

    let events_before_retry = diagnostics.events.borrow().clone();
    assert_eq!(
        reopened.mark_read(&caller("A"), read),
        Ok(MutationOutcome::Unchanged)
    );
    assert_eq!(
        reopened.dismiss(&caller("A"), dismissed),
        Ok(MutationOutcome::Unchanged)
    );
    assert_eq!(*diagnostics.events.borrow(), events_before_retry);
    assert_eq!(after.commit_attempts.get(), 0);

    after.fail_next_commit.set(true);
    assert!(reopened
        .publish(&caller("A"), make_notice("not committed"))
        .is_err());
    assert_eq!(query_active(&mut reopened, "A")[0].id, read);

    let new_notice = publish(&mut reopened, "A", make_notice("after restart"));
    let ids: Vec<_> = query_active(&mut reopened, "A")
        .into_iter()
        .map(|notice| notice.id)
        .collect();
    assert_eq!(ids, [read, new_notice]);
    assert_eq!(after.snapshot("B"), Some(before_b));
    assert_eq!(after.commit_attempts.get(), 2);
}

#[test]
fn deferred_notification_keeps_its_release_time_after_reopen() {
    let quota = StoreQuota::default();
    let (mut service, shared, _, store, _) = make_service(quota);
    let until = Timestamp(200);
    shared.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(until));
    let deferred = request(
        "app.notes",
        public_text("deferred across reopen"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        vec![action("notes.open")],
    );
    let id = publish(&mut service, "A", deferred);
    assert!(query_active(&mut service, "A").is_empty());
    let committed = store.snapshot("A").unwrap();
    drop(service);

    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), committed.clone());
    let (mut reopened, shared, clock, after, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    let open = ActionId::new("notes.open").unwrap();
    clock.set(199);
    assert!(query_active(&mut reopened, "A").is_empty());
    assert_eq!(
        reopened.activate_action(&caller("A"), id, &open),
        Err(NotificationError::Expired)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);

    clock.set(200);
    let visible = query_active(&mut reopened, "A");
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, id);
    assert_eq!(visible[0].created_at, Timestamp(100));
    assert_eq!(visible[0].delivery, DeliveryState::Deferred { until });
    assert!(reopened.activate_action(&caller("A"), id, &open).is_ok());
    assert_eq!(shared.0.borrow().action_provider_calls, 1);
    assert_eq!(after.snapshot("A"), Some(committed));
    assert_eq!(after.commit_attempts.get(), 0);
}

#[test]
fn reopen_uses_the_last_committed_lifecycle_after_dismiss_write_fails() {
    let quota = StoreQuota::default();
    let (mut service, _, _, store, _) = make_service(quota);
    let id = publish(&mut service, "A", plain_request("visible before dismiss"));
    let committed = store.snapshot("A").unwrap();
    store.fail_next_commit.set(true);
    assert_eq!(
        service.dismiss(&caller("A"), id),
        Err(NotificationError::PersistenceUnavailable)
    );
    let observed = store.snapshot("A").unwrap();
    assert_eq!(observed, committed);
    drop(service);

    let mut persistence = TestStore::new(quota);
    persistence.inner.inject_snapshot("A".into(), observed);
    let (mut reopened, _, _, after, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    let active = query_active(&mut reopened, "A");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, id);
    assert_eq!(active[0].read_state, ReadState::Unread);
    assert_eq!(
        reopened.dismiss(&caller("A"), id),
        Ok(MutationOutcome::Changed)
    );
    assert!(query_active(&mut reopened, "A").is_empty());
    assert_eq!(after.commit_attempts.get(), 1);
}

#[test]
fn acknowledge_retries_from_the_last_snapshot_after_reopen() {
    let quota = StoreQuota::default();
    let (mut service, _, _, store, diagnostics) = make_service(quota);
    let notice = request(
        "app.notes",
        public_text("pending acknowledgement"),
        public_text("body"),
        Priority::Normal,
        None,
        None,
        vec![action("notes.open")],
    );
    let id = publish(&mut service, "A", notice);
    let before = store.snapshot("A").unwrap();
    store.fail_next_commit.set(true);
    assert_eq!(
        service.acknowledge(&caller("A"), id),
        Err(NotificationError::PersistenceUnavailable)
    );
    assert_eq!(store.snapshot("A"), Some(before.clone()));
    assert!(diagnostics
        .events
        .borrow()
        .iter()
        .all(|event| event.code != NotificationEventCode::Acknowledged));
    drop(service);

    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), before.clone());
    let (mut reopened, _, _, after, diagnostics) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    let active = query_active(&mut reopened, "A");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, id);
    assert_eq!(active[0].read_state, ReadState::Unread);
    assert_eq!(after.commit_attempts.get(), 0);

    let open = ActionId::new("notes.open").unwrap();
    assert!(reopened.activate_action(&caller("A"), id, &open).is_ok());
    let events_before_ack = diagnostics.events.borrow().len();
    assert_eq!(
        reopened.acknowledge(&caller("A"), id),
        Ok(MutationOutcome::Changed)
    );
    assert_eq!(
        reopened.acknowledge(&caller("A"), id),
        Ok(MutationOutcome::Unchanged)
    );
    assert_eq!(after.commit_attempts.get(), 1);
    assert_eq!(
        after.snapshot("A").unwrap().generation(),
        before.generation() + 1
    );
    {
        let events = diagnostics.events.borrow();
        let events = &events[events_before_ack..];
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].code, NotificationEventCode::Acknowledged);
        assert_eq!(events[0].notification_id, Some(id));
    }

    let acknowledged = after.snapshot("A").unwrap();
    drop(reopened);
    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), acknowledged.clone());
    let (mut restarted, shared, _, after_restart, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    let rows = restarted
        .query(
            &caller("A"),
            NotificationQuery {
                lifecycle: Some(LifecycleState::Acknowledged),
                ..NotificationQuery::default()
            },
        )
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].read_state, ReadState::Read);
    assert_eq!(
        restarted.activate_action(&caller("A"), id, &open),
        Err(NotificationError::Expired)
    );
    assert_eq!(shared.0.borrow().action_provider_calls, 0);
    assert_eq!(after_restart.snapshot("A"), Some(acknowledged));
    assert_eq!(after_restart.commit_attempts.get(), 0);
}

#[test]
fn m14_export_requires_notification_visibility() {
    for decision in [
        PolicyDecision::DeferUntil(Timestamp(200)),
        PolicyDecision::SuppressWithRetention(Timestamp(200)),
    ] {
        let (mut service, shared, clock, _, _) = make_service(StoreQuota::default());
        shared.0.borrow_mut().policy = Ok(decision);
        let viewer = caller("A");
        let id = publish(&mut service, "A", plain_request("scheduled fixture"));
        assert_eq!(service.export(&viewer, id), Err(NotificationError::Expired));

        clock.set(200);
        if decision == PolicyDecision::DeferUntil(Timestamp(200)) {
            assert_eq!(service.export(&viewer, id).unwrap().id, id);
        } else {
            assert_eq!(service.export(&viewer, id), Err(NotificationError::Expired));
        }
    }
}

#[test]
fn m14_state_changes_require_notification_visibility() {
    for decision in [
        PolicyDecision::DeferUntil(Timestamp(200)),
        PolicyDecision::SuppressWithRetention(Timestamp(200)),
    ] {
        let (mut service, shared, clock, store, _) = make_service(StoreQuota::default());
        shared.0.borrow_mut().policy = Ok(decision);
        let viewer = caller("A");
        let id = publish(&mut service, "A", plain_request("scheduled fixture"));
        let before = store.snapshot("A").unwrap();

        assert_eq!(
            service.mark_read(&viewer, id),
            Err(NotificationError::Expired)
        );
        assert_eq!(
            service.acknowledge(&viewer, id),
            Err(NotificationError::Expired)
        );
        assert_eq!(
            service.dismiss(&viewer, id),
            Err(NotificationError::Expired)
        );
        assert_eq!(store.snapshot("A"), Some(before));

        if decision == PolicyDecision::DeferUntil(Timestamp(200)) {
            clock.set(200);
            assert!(service.mark_read(&viewer, id).is_ok());
            assert!(service.acknowledge(&viewer, id).is_ok());
            assert!(service.dismiss(&viewer, id).is_ok());
        }
    }
}

#[test]
fn m14_record_operations_authorize_before_checking_visibility() {
    let (mut service, shared, clock, store, _) = make_service(StoreQuota::default());
    shared.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(Timestamp(200)));
    let id = publish(&mut service, "A", plain_request("scheduled fixture"));
    let before = store.snapshot("A").unwrap();
    let viewer = caller("A");
    let locale = locale();
    assert_eq!(
        service.ui_view(&viewer, id, &locale),
        Err(NotificationError::Expired)
    );
    let mut denied = caller("A");
    denied.allow_record_operations = false;

    for time in [199, 200] {
        clock.set(time);
        assert_eq!(
            service.ui_view(&denied, id, &locale),
            Err(NotificationError::PermissionDenied)
        );
        assert_eq!(
            service.export(&denied, id),
            Err(NotificationError::PermissionDenied)
        );
        for result in [
            service.mark_read(&denied, id),
            service.acknowledge(&denied, id),
            service.dismiss(&denied, id),
        ] {
            assert_eq!(result, Err(NotificationError::PermissionDenied));
        }
        assert_eq!(store.snapshot("A"), Some(before.clone()));
    }
    assert_eq!(service.ui_view(&viewer, id, &locale).unwrap().id, id);
}

#[test]
fn reopening_preserves_notification_order_at_the_same_timestamp() {
    let quota = StoreQuota::default();
    let (mut service, _, clock, store, _) = service_with_ids(
        quota,
        PolicyFailureMode::Reject,
        TestStore::new(quota),
        SequenceIds::with_reversed_first_pair(),
    );
    let first = publish(&mut service, "A", plain_request("first at this instant"));
    let second = publish(&mut service, "A", plain_request("second at this instant"));
    assert!(second < first);
    clock.set(101);
    let recent = publish(
        &mut service,
        "A",
        plain_request("later at the same priority"),
    );
    let before = query_active(&mut service, "A");
    assert_eq!(
        before.iter().map(|row| row.id).collect::<Vec<_>>(),
        [recent, second, first]
    );
    let first_two_unread = NotificationQuery {
        limit: 2,
        lifecycle: Some(LifecycleState::Active),
        read_state: Some(ReadState::Unread),
        ..NotificationQuery::default()
    };
    let expected = service
        .query(&caller("A"), first_two_unread.clone())
        .unwrap();
    assert_eq!(
        expected.iter().map(|row| row.id).collect::<Vec<_>>(),
        [recent, second]
    );
    let committed = store.snapshot("A").unwrap();
    drop(service);

    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), committed.clone());
    let (mut reopened, _, clock, after, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    clock.set(101);
    assert_eq!(query_active(&mut reopened, "A"), before);
    assert_eq!(
        reopened
            .query(&caller("A"), first_two_unread.clone())
            .unwrap(),
        expected
    );
    assert_eq!(after.snapshot("A"), Some(committed));
    assert_eq!(after.commit_attempts.get(), 0);

    assert_eq!(
        reopened.mark_read(&caller("A"), recent),
        Ok(MutationOutcome::Changed)
    );
    let updated = reopened
        .query(&caller("A"), first_two_unread.clone())
        .unwrap();
    assert_eq!(
        updated.iter().map(|row| row.id).collect::<Vec<_>>(),
        [second, first]
    );
    let committed = after.snapshot("A").unwrap();
    drop(reopened);
    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), committed.clone());
    let (mut restarted, _, clock, after_restart, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    clock.set(101);
    assert_eq!(
        restarted.query(&caller("A"), first_two_unread).unwrap(),
        updated
    );
    assert_eq!(after_restart.snapshot("A"), Some(committed));
    assert_eq!(after_restart.commit_attempts.get(), 0);
}

#[test]
fn home_keeps_unobserved_time_bound_rows_hidden_when_clock_continuity_is_unproven() {
    let quota = StoreQuota::default();
    let (mut service, adapters, clock, store, _) = make_service(quota);
    let retained = publish(&mut service, "A", expiry_request(None));
    clock.set(101);
    let expiring = publish(&mut service, "A", expiry_request(Some(Timestamp(120))));
    adapters.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(Timestamp(105)));
    let deferred = publish(&mut service, "A", expiry_request(None));
    let saved = store.snapshot("A").unwrap();
    drop(service);

    // The previous owner stopped at 101 without observing expiry at 120.
    // On restart a wall clock rolled back to 110 would show the expiring row.
    let mut persistence = TestStore::new(quota);
    persistence.inner.inject_snapshot("A".into(), saved.clone());
    let (mut reopened, _, clock, after, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    clock.set(110);
    assert!(reopened.ui_view(&caller("A"), expiring, &locale()).is_ok());
    assert!(reopened.ui_view(&caller("A"), deferred, &locale()).is_ok());

    let visible = reopened
        .read_home_without_clock_continuity(&caller("A"), &locale())
        .unwrap()
        .unwrap();
    assert_eq!(visible.id, retained);
    assert_eq!(after.snapshot("A").unwrap(), saved);
    assert_eq!(after.commit_attempts.get(), 0);
}

#[cfg(feature = "snapshot-json")]
#[test]
fn home_expiry_is_durable_before_reopen_with_an_earlier_clock() {
    let quota = StoreQuota::default();
    let (mut service, _, clock, store, _) = make_service(quota);
    let still_visible = publish(&mut service, "A", expiry_request(None));
    let expired = publish(&mut service, "A", expiry_request(Some(Timestamp(120))));
    assert_eq!(
        service.mark_read(&caller("A"), still_visible),
        Ok(MutationOutcome::Changed)
    );
    publish(&mut service, "B", expiry_request(Some(Timestamp(120))));
    let original = store.snapshot("A").unwrap();
    let foreign = store.snapshot("B").unwrap();
    let initial_commits = store.commit_attempts.get();

    clock.set(119);
    service
        .read_home_after_reconciling_expiry(&caller("A"), &locale(), Timestamp(119))
        .unwrap();
    assert_eq!(store.commit_attempts.get(), initial_commits);

    clock.set(120);
    store.fail_next_commit.set(true);
    assert_eq!(
        service.read_home_after_reconciling_expiry(&caller("A"), &locale(), Timestamp(120)),
        Err(NotificationError::PersistenceUnavailable)
    );
    assert_eq!(store.snapshot("A").unwrap(), original);

    let projected = service
        .read_home_after_reconciling_expiry(&caller("A"), &locale(), Timestamp(120))
        .unwrap()
        .unwrap();
    assert_eq!(projected.id, still_visible);
    assert_eq!(projected.read_state, ReadState::Read);
    let committed = store.snapshot("A").unwrap();
    assert_eq!(committed.generation(), original.generation() + 1);
    assert!(committed
        .records()
        .iter()
        .all(|record| record.id() != expired));
    assert_eq!(store.snapshot("B").unwrap(), foreign);

    let bytes = snapshot_json::encode(&committed, |source| {
        SafeSourceReference::new(source.clone()).map_err(|_| PersistenceError::Corrupt)
    })
    .unwrap();
    let reopened =
        snapshot_json::decode(&bytes, |_, source| Ok(source.as_str().to_string())).unwrap();
    let mut persistence = TestStore::new(quota);
    persistence.inner.inject_snapshot("A".into(), reopened);
    let (mut restarted, _, clock, after, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    clock.set(110);
    assert_eq!(
        restarted.read_home_after_reconciling_expiry(&caller("A"), &locale(), Timestamp(110)),
        Ok(Some(projected))
    );
    assert_eq!(after.commit_attempts.get(), 0);
    assert_eq!(after.snapshot("A").unwrap(), committed);
}

#[test]
fn notification_that_expires_while_stopped_stays_hidden_after_reopen() {
    let quota = StoreQuota::default();
    let (mut service, shared, _, store, _) = make_service(quota);
    shared.0.borrow_mut().policy = Ok(PolicyDecision::DeferUntil(Timestamp(110)));
    let expired = publish(&mut service, "A", expiry_request(Some(Timestamp(120))));
    shared.0.borrow_mut().policy = Ok(PolicyDecision::Permit);
    let active = publish(&mut service, "A", expiry_request(Some(Timestamp(150))));
    let other = publish(&mut service, "B", expiry_request(Some(Timestamp(150))));
    let before_a = store.snapshot("A").unwrap();
    let before_b = store.snapshot("B").unwrap();
    drop(service);

    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), before_a.clone());
    persistence
        .inner
        .inject_snapshot("B".into(), before_b.clone());
    let (mut reopened, _, clock, after, diagnostics) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    clock.set(120);

    let shown = query_active(&mut reopened, "A");
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id, active);
    assert_ne!(shown[0].id, expired);
    assert_eq!(query_active(&mut reopened, "B")[0].id, other);
    assert_eq!(after.snapshot("A").as_ref(), Some(&before_a));
    assert_eq!(after.snapshot("B").as_ref(), Some(&before_b));
    assert_eq!(after.commit_attempts.get(), 0);

    after.fail_next_commit.set(true);
    assert_eq!(
        reopened.cleanup_expired(&caller("A")),
        Err(NotificationError::PersistenceUnavailable)
    );
    assert_eq!(after.snapshot("A").as_ref(), Some(&before_a));
    assert_eq!(query_active(&mut reopened, "A"), shown);
    assert_eq!(
        reopened.cleanup_expired(&caller("A")).unwrap().expired,
        [expired]
    );
    assert_eq!(query_active(&mut reopened, "A"), shown);
    assert_eq!(after.snapshot("B"), Some(before_b));
    assert_eq!(after.commit_attempts.get(), 2);
    let events = diagnostics.events.borrow();
    let expired_events: Vec<_> = events
        .iter()
        .filter(|event| event.code == NotificationEventCode::Expired)
        .collect();
    assert_eq!(expired_events.len(), 1);
    assert_eq!(expired_events[0].count, 1);

    let cleaned = after.snapshot("A").unwrap();
    assert_eq!(cleaned.generation(), before_a.generation() + 1);
    drop(reopened);
    let mut persistence = TestStore::new(quota);
    persistence
        .inner
        .inject_snapshot("A".into(), cleaned.clone());
    let (mut restarted, _, clock, after_restart, _) =
        service_with(quota, PolicyFailureMode::Reject, persistence);
    // Even an earlier wall clock cannot show an item already removed.
    clock.set(115);
    assert_eq!(query_active(&mut restarted, "A"), shown);
    assert!(restarted
        .cleanup_expired(&caller("A"))
        .unwrap()
        .expired
        .is_empty());
    assert_eq!(after_restart.snapshot("A"), Some(cleaned));
    assert_eq!(after_restart.commit_attempts.get(), 0);
}

#[cfg(feature = "snapshot-json")]
#[test]
fn json_body_preserves_notification_operations_on_reopen() {
    use nagi_model::ObjectId;
    use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};

    #[derive(Default)]
    struct OwnerSnapshot(Option<Snapshot>);

    impl SnapshotStorage for OwnerSnapshot {
        type Error = ();

        fn read(&self, object: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
            assert_eq!(object, ObjectId(7));
            Ok(self.0.clone())
        }

        fn compare_and_replace(
            &mut self,
            object: ObjectId,
            expected: Option<Revision>,
            bytes: &[u8],
        ) -> ConditionalWriteOutcome<Self::Error> {
            assert_eq!(object, ObjectId(7));
            let current = self.0.as_ref().map(|snapshot| snapshot.revision);
            if expected != current {
                return ConditionalWriteOutcome::Conflict {
                    current_revision: current,
                };
            }
            let revision = Revision::new(current.map_or(1, |previous| previous.get() + 1)).unwrap();
            self.0 = Some(Snapshot::new(revision, bytes.to_vec()));
            ConditionalWriteOutcome::Applied { revision }
        }
    }

    fn resolve(kind: SourceKind, key: &SafeSourceReference) -> Result<String, CorruptionCode> {
        if kind == SourceKind::Application && key.as_str() == "app.notes" {
            Ok(key.as_str().into())
        } else {
            Err(CorruptionCode::IntegrityFailure)
        }
    }

    type JsonFixtureService<'a> = NotificationService<
        MockAdapters,
        OwnerProfileNotificationStore<'a, OwnerSnapshot, String, String>,
        FakeClock,
        SequenceIds,
        NullNotificationDiagnostics,
    >;

    fn service<'a>(media: &'a mut OwnerSnapshot, profile: &'a String) -> JsonFixtureService<'a> {
        let quota = StoreQuota::default();
        let codec = NotificationSnapshotCodec {
            decode: |bytes| snapshot_json::decode(bytes, resolve),
            encode: |snapshot| {
                snapshot_json::encode(snapshot, |identity| {
                    SafeSourceReference::new(identity).map_err(|_| PersistenceError::Corrupt)
                })
            },
        };
        let store = OwnerProfileNotificationStore::new(
            OwnerNotificationSnapshot::new(media, ObjectId(7)),
            profile,
            quota,
            StoreUsage::default(),
            codec,
        )
        .unwrap();
        NotificationService::new(
            MockAdapters(Shared::new()),
            store,
            FakeClock::new(100),
            SequenceIds::increasing(1),
            NullNotificationDiagnostics,
            quota,
            PolicyFailureMode::Reject,
        )
        .unwrap()
    }

    let profile = String::from("A");
    let mut media = OwnerSnapshot::default();
    let id = {
        let mut app = service(&mut media, &profile);
        let id = app
            .publish(
                &caller("A"),
                request(
                    "app.notes",
                    localized("notify.test.title"),
                    sensitive_text("private fixture"),
                    Priority::Normal,
                    Some(Timestamp(150)),
                    Some(GroupingKey::new("notes").unwrap()),
                    vec![action("notes.open")],
                ),
            )
            .unwrap()
            .id;
        assert_eq!(
            app.query(&caller("A"), NotificationQuery::default())
                .unwrap()[0]
                .id,
            id
        );
        assert_eq!(
            app.mark_read(&caller("A"), id),
            Ok(MutationOutcome::Changed)
        );
        id
    };
    let after_read = media.0.clone().unwrap();
    let decoded = snapshot_json::decode(&after_read.bytes, resolve).unwrap();
    assert_eq!(decoded.generation(), 2);
    assert_eq!(decoded.records()[0].body(), &NotificationContent::Redacted);
    assert_eq!(decoded.records()[0].expires_at(), Some(Timestamp(150)));
    assert_eq!(
        decoded.records()[0].actions()[0].id().as_str(),
        "notes.open"
    );
    assert!(!String::from_utf8(after_read.bytes)
        .unwrap()
        .contains("private fixture"));

    {
        let mut reopened = service(&mut media, &profile);
        let rows = reopened
            .query(&caller("A"), NotificationQuery::default())
            .unwrap();
        assert_eq!((rows[0].id, rows[0].read_state), (id, ReadState::Read));
        assert!(reopened
            .query(&caller("B"), NotificationQuery::default())
            .is_err());
        assert_eq!(
            reopened.dismiss(&caller("A"), id),
            Ok(MutationOutcome::Changed)
        );
    }
    let saved = media.0.unwrap();
    let dismissed = snapshot_json::decode(&saved.bytes, resolve).unwrap();
    assert_eq!(dismissed.generation(), 3);
    assert_eq!(dismissed.records()[0].id(), id);
    assert_eq!(
        dismissed.records()[0].lifecycle(),
        LifecycleState::Dismissed
    );

    let mut malformed: serde_json::Value = serde_json::from_slice(&saved.bytes).unwrap();
    malformed["records"][0]["unknown"] = serde_json::Value::Bool(true);
    assert_eq!(
        snapshot_json::decode(&serde_json::to_vec(&malformed).unwrap(), resolve),
        Err(CorruptionCode::MalformedSnapshot)
    );
}

#[test]
fn sequential_owner_scopes_keep_the_notification_id_source() {
    let quota = StoreQuota::default();
    let (service, _, _, _, _) = make_service(quota);
    let notice = || {
        request(
            "app.notes",
            public_text("Saved"),
            public_text("Body"),
            Priority::Normal,
            None,
            None,
            Vec::new(),
        )
    };
    let (service, first) = service.with_persistence(TestStore::new(quota), |scoped| {
        scoped.publish(&caller("A"), notice()).unwrap().id
    });
    let (_, second) = service.with_persistence(TestStore::new(quota), |scoped| {
        scoped.publish(&caller("A"), notice()).unwrap().id
    });

    assert_eq!(first.as_bytes(), &1u128.to_be_bytes());
    assert_eq!(second.as_bytes(), &2u128.to_be_bytes());
}
