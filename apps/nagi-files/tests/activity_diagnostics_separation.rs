//! M04.06: diagnostic and maintenance work is not silently recorded as user
//! Activity. Files writes Activity only for typed, user-visible operations and
//! keeps reads, provider outages, refusals and hook failures out of the log.

use std::sync::{Arc, Mutex};

use nagi_files::{
    ActivityEvent, ActivityOutcome, ActivitySink, Actor, CapabilityGrant, CapabilityRight,
    CapabilitySet, FileName, FilesErrorKind, FilesSearchProvider, FilesService, HookStatus,
    InMemoryProvider, Location, FILES_ACTIONS,
};

#[derive(Clone, Default)]
struct Recorder {
    events: Arc<Mutex<Vec<ActivityEvent>>>,
    refuse_next: Arc<Mutex<bool>>,
}

impl Recorder {
    fn events(&self) -> Vec<ActivityEvent> {
        self.events.lock().expect("activity mutex").clone()
    }
}

impl ActivitySink for Recorder {
    fn record(&mut self, event: &ActivityEvent) -> Result<(), String> {
        self.events
            .lock()
            .expect("activity mutex")
            .push(event.clone());
        let mut refuse = self.refuse_next.lock().expect("refusal mutex");
        if std::mem::take(&mut *refuse) {
            return Err("activity store offline: diagnostic detail".into());
        }
        Ok(())
    }
}

fn all_rights() -> CapabilitySet {
    CapabilitySet::from_grants(
        [
            CapabilityRight::Read,
            CapabilityRight::Enumerate,
            CapabilityRight::Create,
            CapabilityRight::Write,
            CapabilityRight::Rename,
        ]
        .map(|right| CapabilityGrant::allow(Location::root(), right)),
    )
}

fn assert_only_typed_user_visible_records(events: &[ActivityEvent]) {
    for event in events {
        assert_eq!(event.app_id, "com.nagi.files");
        assert!(
            FILES_ACTIONS
                .iter()
                .any(|action| action.id == event.action_id),
            "{} is not a declared Files action",
            event.action_id
        );
        let text = format!("{event:?}");
        for diagnostic in ["offline", "diagnostic", "provider", "debug"] {
            assert!(!text.contains(diagnostic), "{text}");
        }
    }
}

#[test]
fn reads_listings_search_and_outages_do_not_write_activity() {
    let mut provider = InMemoryProvider::new();
    let report = Location::parse("report.txt").unwrap();
    provider.insert_file(&report, b"quarterly report").unwrap();
    provider
        .insert_folder(&Location::parse("archive").unwrap())
        .unwrap();
    let recorder = Recorder::default();
    let mut service =
        FilesService::new(provider, all_rights()).with_activity_sink(recorder.clone());

    service.list(&Location::root()).unwrap();
    service.metadata(&report).unwrap();
    assert_eq!(service.read_file(&report).unwrap(), b"quarterly report");
    service.list_trash().unwrap();
    let hits = FilesSearchProvider::default()
        .search(&mut service, &Location::root(), "report", 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(
        service
            .metadata(&Location::parse("missing.txt").unwrap())
            .unwrap_err()
            .kind,
        FilesErrorKind::NotFound
    );

    service
        .provider_mut()
        .set_unavailable("offline: diagnostic probe");
    assert_eq!(
        service.list(&Location::root()).unwrap_err().kind,
        FilesErrorKind::ProviderUnavailable
    );
    service.provider_availability();
    service.provider_mut().set_available();
    service.list(&Location::root()).unwrap();

    assert!(
        recorder.events().is_empty(),
        "non-mutating and diagnostic work was recorded: {:?}",
        recorder.events()
    );
}

#[test]
fn user_operations_are_recorded_once_with_their_actor_and_typed_action() {
    let mut provider = InMemoryProvider::new();
    let report = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"draft")
        .unwrap();
    let recorder = Recorder::default();
    let mut service =
        FilesService::new(provider, all_rights()).with_activity_sink(recorder.clone());

    let (renamed, rename) = service
        .rename(&report, &FileName::parse("final.txt").unwrap(), Actor::User)
        .unwrap();
    assert_eq!(rename.activity, HookStatus::Recorded);
    let (_, maintenance) = service
        .create_folder(
            &Location::root(),
            &FileName::parse("index-cache").unwrap(),
            Actor::System,
        )
        .unwrap();
    assert_eq!(maintenance.activity, HookStatus::Recorded);

    let events = recorder.events();
    assert_only_typed_user_visible_records(&events);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].actor, Actor::User);
    assert_eq!(events[0].action_id, "files.rename");
    assert_eq!(events[0].result, ActivityOutcome::Succeeded);
    assert_eq!(events[0].target_resources, [renamed.id]);
    assert_eq!(events[0].transaction_id, rename.transaction_id);
    // Work started by the system stays attributed to the system; it is never
    // presented as something the user did.
    assert_eq!(events[1].actor, Actor::System);
    assert_eq!(events[1].action_id, "files.create_folder");
}

#[test]
fn a_failed_activity_write_is_reported_to_the_caller_and_not_logged_as_activity() {
    let mut provider = InMemoryProvider::new();
    let report = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"draft")
        .unwrap();
    let recorder = Recorder::default();
    *recorder.refuse_next.lock().unwrap() = true;
    let mut service =
        FilesService::new(provider, all_rights()).with_activity_sink(recorder.clone());

    let (_, result) = service
        .rename(&report, &FileName::parse("final.txt").unwrap(), Actor::User)
        .unwrap();
    assert_eq!(
        result.activity,
        HookStatus::Failed("activity store offline: diagnostic detail".into())
    );

    // The single attempt is the user's rename. The sink's own failure text is
    // returned to the caller and is not written back as another record.
    let events = recorder.events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_only_typed_user_visible_records(&events);
    assert_eq!(events[0].action_id, "files.rename");
}

#[test]
fn a_refused_operation_is_returned_to_the_caller_and_writes_no_activity() {
    let mut provider = InMemoryProvider::new();
    let report = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"draft")
        .unwrap();
    let read_only = CapabilitySet::from_grants(
        [CapabilityRight::Read, CapabilityRight::Enumerate]
            .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let recorder = Recorder::default();
    let mut service = FilesService::new(provider, read_only).with_activity_sink(recorder.clone());

    let error = service
        .rename(&report, &FileName::parse("final.txt").unwrap(), Actor::User)
        .unwrap_err();
    assert_eq!(error.kind, FilesErrorKind::PermissionDenied);
    // The refusal reaches the caller as an error. Nothing was changed, so no
    // Activity record claims that the rename or an internal check happened.
    assert!(recorder.events().is_empty(), "{:?}", recorder.events());
    assert_eq!(
        service.list(&Location::root()).unwrap()[0].name.as_str(),
        "report.txt"
    );
}
