use super::*;
use crate::settings_store::codec::encode_replacement;
use nagi_model::ObjectId;
use nagi_persistence_contract::{Snapshot, SnapshotStorage};
use nagi_ui::ThemeMode;
use std::thread;

const KEY: ObjectId = ObjectId(7);

#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// The scope refuses before it lends storage.
    ScopeBefore,
    /// The scope fails after storage was used.
    ScopeAfter,
    Read,
    NotApplied,
    Unknown,
}

struct Disk {
    current: Option<Snapshot>,
    writes: usize,
    fault: Fault,
    during_write: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Clone)]
struct Scope(Arc<Mutex<Disk>>);

impl Scope {
    fn new(current: Option<Snapshot>) -> Self {
        Self(Arc::new(Mutex::new(Disk {
            current,
            writes: 0,
            fault: Fault::None,
            during_write: None,
        })))
    }

    fn fail(self, fault: Fault) -> Self {
        self.0.lock().unwrap().fault = fault;
        self
    }

    fn during_write(self, effect: impl FnOnce() + Send + 'static) -> Self {
        self.0.lock().unwrap().during_write = Some(Box::new(effect));
        self
    }

    fn current(&self) -> Option<Snapshot> {
        self.0.lock().unwrap().current.clone()
    }

    fn writes(&self) -> usize {
        self.0.lock().unwrap().writes
    }
}

impl SettingsSnapshotScope for Scope {
    type StorageError = ();
    type ScopeError = ();

    fn with_settings_storage<R, F>(&mut self, operation: F) -> Result<R, ()>
    where
        F: FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = ()>) -> R,
    {
        let mut disk = self.0.lock().unwrap();
        if disk.fault == Fault::ScopeBefore {
            return Err(());
        }
        let result = operation(KEY, &mut *disk);
        if disk.fault == Fault::ScopeAfter {
            return Err(());
        }
        Ok(result)
    }
}

impl SnapshotStorage for Disk {
    type Error = ();

    fn read(&self, key: ObjectId) -> Result<Option<Snapshot>, ()> {
        assert_eq!(key, KEY);
        match self.fault {
            Fault::Read => Err(()),
            _ => Ok(self.current.clone()),
        }
    }

    fn compare_and_replace(
        &mut self,
        key: ObjectId,
        expected: Option<Revision>,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<()> {
        assert_eq!(key, KEY);
        self.writes += 1;
        if let Some(effect) = self.during_write.take() {
            effect();
        }
        let current_revision = self.current.as_ref().map(|snapshot| snapshot.revision);
        match self.fault {
            Fault::NotApplied => return ConditionalWriteOutcome::NotApplied { error: () },
            Fault::Unknown => return ConditionalWriteOutcome::OutcomeUnknown { error: () },
            _ if expected != current_revision => {
                return ConditionalWriteOutcome::Conflict { current_revision }
            }
            _ => {}
        }
        let revision = Revision::new(expected.map_or(0, Revision::get) + 1).unwrap();
        self.current = Some(Snapshot::new(revision, bytes.to_vec()));
        ConditionalWriteOutcome::Applied { revision }
    }
}

#[derive(Clone, Default)]
struct Session(Arc<AtomicBool>);

impl Session {
    fn end(&self) {
        self.0.store(true, Ordering::Release);
    }
}

impl LiveSession for Session {
    fn with_live<R>(&self, effect: impl FnOnce() -> R) -> io::Result<R> {
        if self.0.load(Ordering::Acquire) {
            return Err(unavailable());
        }
        Ok(effect())
    }
}

type Worker = super::super::worker::files::OwnerWorker<SettingsOwner<Scope, Session>>;

struct Served {
    worker: Worker,
    app: UnixStream,
    mirrors: Receiver<LocaleMirrorRequest>,
    committed: Receiver<ConfirmedSettingsCommit>,
    session: Session,
    /// Writing here makes the child's descriptor readable, as an exit does.
    child: UnixStream,
}

fn serve_scope(scope: &Scope) -> Served {
    let (app, channel) = UnixStream::pair().unwrap();
    app.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let (child, child_fd) = UnixStream::pair().unwrap();
    let session = Session::default();
    let (mirrors, requests) = sync_channel(1);
    let (publisher, committed) = sync_channel(2);
    let Ok(worker) = Worker::start(
        SettingsOwner {
            scope: Mutex::new(scope.clone()),
            session: session.clone(),
            mirrors,
            publisher,
        },
        channel,
        move |owner, socket, stopped| {
            let _ = serve(owner, socket, child_fd.as_raw_fd(), stopped);
        },
    ) else {
        panic!("start the Settings worker");
    };
    Served {
        worker,
        app,
        mirrors: requests,
        committed,
        session,
        child,
    }
}

impl Served {
    fn send(&mut self, request: &SettingsOwnerRequest) {
        wire::write_request(&mut self.app, request).unwrap();
    }

    fn reply(&mut self) -> io::Result<SettingsOwnerReply> {
        wire::read_reply(&mut self.app)
    }

    fn ask(&mut self, request: &SettingsOwnerRequest) -> SettingsOwnerReply {
        self.send(request);
        self.reply().unwrap()
    }

    fn close(&mut self) {
        let joined =
            self.worker
                .reap_and_wait(|| Ok::<_, ()>(()), Duration::from_secs(2), || {}, || {});
        assert_eq!(joined, Ok(true));
    }
}

fn first(locale: Locale, theme: ThemeMode) -> Vec<u8> {
    encode_replacement(None, locale, theme).unwrap().1
}

fn snapshot(revision: u64, bytes: Vec<u8>) -> Snapshot {
    Snapshot::new(Revision::new(revision).unwrap(), bytes)
}

fn replace(expected_revision: Option<u64>, bytes: &[u8]) -> SettingsOwnerRequest {
    SettingsOwnerRequest::Replace {
        expected_revision,
        bytes: bytes.to_vec(),
    }
}

fn outcome(outcome: SettingsOwnerWriteOutcome) -> SettingsOwnerReply {
    SettingsOwnerReply::WriteOutcome { outcome }
}

#[test]
fn a_child_saves_and_reads_back_its_settings() {
    let scope = Scope::new(None);
    let mut served = serve_scope(&scope);
    assert_eq!(
        served.ask(&SettingsOwnerRequest::Read),
        SettingsOwnerReply::Snapshot { snapshot: None }
    );
    let japanese = first(Locale::JaJp, ThemeMode::Dark);
    assert_eq!(
        served.ask(&replace(None, &japanese)),
        outcome(SettingsOwnerWriteOutcome::Applied { revision: 1 })
    );
    let (_, english) = encode_replacement(Some(&japanese), Locale::EnUs, ThemeMode::Light).unwrap();
    assert_eq!(
        served.ask(&replace(Some(1), &english)),
        outcome(SettingsOwnerWriteOutcome::Applied { revision: 2 })
    );
    let (_, third) = encode_replacement(Some(&english), Locale::EnUs, ThemeMode::Light).unwrap();
    assert_eq!(
        served.ask(&replace(Some(2), &third)),
        outcome(SettingsOwnerWriteOutcome::Applied { revision: 3 })
    );
    assert_eq!(
        served.committed.try_iter().collect::<Vec<_>>(),
        [
            ConfirmedSettingsCommit::from_applied(1, &japanese).unwrap(),
            ConfirmedSettingsCommit::from_applied(2, &english).unwrap(),
        ]
    );
    served.close();

    let mut reopened = serve_scope(&scope);
    assert_eq!(
        reopened.ask(&SettingsOwnerRequest::Read),
        SettingsOwnerReply::Snapshot {
            snapshot: Some(WireSnapshot {
                revision: 3,
                bytes: third,
            })
        }
    );
}

#[test]
fn applied_owner_writes_reach_the_profile_subscriber_in_order() {
    use super::super::saved_settings::refresh_subscriber;
    use crate::settings_store::preferences::ProfileSettingsWatch;
    use codec::ProfileChoiceUpdate;
    use nagi_settings_watch_contract::{Changes, Language, ModelPreference, Settings, Update};
    use std::num::NonZeroU64;

    let scope = Scope::new(None);
    let (mut watch, _) =
        ProfileSettingsWatch::open(scope.clone(), NonZeroU64::new(1).unwrap(), Locale::EnUs)
            .unwrap();
    let mut subscriber = refresh_subscriber(&mut watch, None).unwrap();
    let mut expected_settings = Settings {
        language: Language::EnUs,
        notifications: false,
        model: ModelPreference::Automatic,
    };
    assert_eq!(subscriber.settings, expected_settings);
    let mut worker = serve_scope(&scope);
    let mut previous = None;

    for (revision, choice, update) in [
        (1, None, Update::Language(Language::JaJp)),
        (
            2,
            Some(ProfileChoiceUpdate::Notifications(true)),
            Update::Notifications(true),
        ),
        (
            3,
            Some(ProfileChoiceUpdate::Model(ModelPreference::Standard)),
            Update::Model(ModelPreference::Standard),
        ),
    ] {
        let (_, bytes) =
            codec::encode_update(previous.as_deref(), Locale::JaJp, ThemeMode::Dark, choice)
                .unwrap();
        let expected = (revision > 1).then_some(revision - 1);
        assert_eq!(
            worker.ask(&replace(expected, &bytes)),
            outcome(SettingsOwnerWriteOutcome::Applied { revision })
        );
        let commits = worker.committed.try_iter().collect::<Vec<_>>();
        assert_eq!(commits.len(), 1);
        watch.refresh_confirmed(&commits).unwrap();
        let Changes::Events(events) = watch.changes_since(subscriber.cursor).unwrap() else {
            panic!("the subscriber must receive one incremental update");
        };
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].update, update);
        match update {
            Update::Language(value) => expected_settings.language = value,
            Update::Notifications(value) => expected_settings.notifications = value,
            Update::Model(value) => expected_settings.model = value,
        }
        subscriber = refresh_subscriber(&mut watch, Some(subscriber)).unwrap();
        assert_eq!(subscriber.cursor, events[0].cursor);
        assert_eq!(subscriber.settings, expected_settings);
        assert_eq!(
            refresh_subscriber(&mut watch, Some(subscriber)).unwrap(),
            subscriber,
            "another poll must not advance the subscriber"
        );
        previous = Some(bytes);
    }

    let saved = watch.snapshot().unwrap();
    assert_eq!(subscriber, saved);
    assert_eq!(
        saved.settings,
        Settings {
            language: Language::JaJp,
            notifications: true,
            model: ModelPreference::Standard,
        }
    );
    assert_eq!(scope.writes(), 3);
    let persisted = scope.current();
    assert_eq!(
        worker.ask(&replace(Some(2), previous.as_ref().unwrap())),
        outcome(SettingsOwnerWriteOutcome::Conflict {
            current_revision: Some(3),
        })
    );
    assert!(worker.committed.try_recv().is_err());
    assert_eq!(watch.snapshot().unwrap(), saved);
    assert_eq!(scope.current(), persisted);
    worker.close();

    let (mut reopened, _) =
        ProfileSettingsWatch::open(scope, NonZeroU64::new(2).unwrap(), Locale::EnUs).unwrap();
    let restarted_subscriber = refresh_subscriber(&mut reopened, Some(subscriber)).unwrap();
    assert_ne!(restarted_subscriber.cursor, subscriber.cursor);
    assert_eq!(restarted_subscriber.settings, saved.settings);
    assert_eq!(restarted_subscriber, reopened.snapshot().unwrap());
}

#[test]
fn a_full_owner_queue_requires_an_authoritative_profile_resnapshot() {
    use crate::settings_store::preferences::ProfileSettingsWatch;
    use codec::ProfileChoiceUpdate;
    use nagi_settings_watch_contract::{Changes, Language, ModelPreference, Settings};
    use std::num::NonZeroU64;

    let scope = Scope::new(None);
    let (mut watch, _) =
        ProfileSettingsWatch::open(scope.clone(), NonZeroU64::new(1).unwrap(), Locale::EnUs)
            .unwrap();
    let initial = watch.snapshot().unwrap();
    let mut worker = serve_scope(&scope);
    let mut previous = None;
    for (revision, choice) in (1..).zip([
        ProfileChoiceUpdate::Notifications(true),
        ProfileChoiceUpdate::Notifications(false),
        ProfileChoiceUpdate::Model(ModelPreference::Standard),
    ]) {
        let (_, bytes) = codec::encode_update(
            previous.as_deref(),
            Locale::JaJp,
            ThemeMode::Dark,
            Some(choice),
        )
        .unwrap();
        let expected = (revision > 1).then_some(revision - 1);
        assert_eq!(
            worker.ask(&replace(expected, &bytes)),
            outcome(SettingsOwnerWriteOutcome::Applied { revision })
        );
        previous = Some(bytes);
    }

    // The worker's test publisher can hold only two records. A missed final
    // event must not turn the valid prefix into a complete replay.
    let commits = worker.committed.try_iter().collect::<Vec<_>>();
    assert_eq!(commits.len(), 2);
    watch.refresh_confirmed(&commits).unwrap();
    let Changes::Resnapshot(replacement) = watch.changes_since(initial.cursor).unwrap() else {
        panic!("the subscriber must discard the incomplete event history");
    };
    assert_ne!(replacement.cursor, initial.cursor);
    assert_eq!(
        replacement.settings,
        Settings {
            language: Language::JaJp,
            notifications: false,
            model: ModelPreference::Standard,
        }
    );
    assert_eq!(
        watch.changes_since(replacement.cursor).unwrap(),
        Changes::Events(Vec::new())
    );
    worker.close();
}

#[test]
fn invalid_replacements_never_reach_storage() {
    let first = first(Locale::JaJp, ThemeMode::Dark);
    let second = encode_replacement(Some(&first), Locale::EnUs, ThemeMode::Dark)
        .unwrap()
        .1;
    let mut magic = second.clone();
    magic[0] ^= 1;
    let mut version = second.clone();
    version[15] += 1;
    let mut payload = second.clone();
    *payload.last_mut().unwrap() ^= 1;
    let cases = [
        ("header", Some(1), magic),
        ("container version", Some(1), version),
        ("checksum", Some(1), payload),
        ("short", Some(1), second[..second.len() - 1].to_vec()),
        ("empty", Some(1), Vec::new()),
        ("same revision", Some(1), first.clone()),
        ("skipped revision", None, second.clone()),
        ("last revision", Some(u64::MAX), second),
    ];
    let scope = Scope::new(Some(snapshot(1, first)));
    let mut served = serve_scope(&scope);
    let before = scope.current();
    for (name, expected, bytes) in cases {
        assert_eq!(
            served.ask(&replace(expected, &bytes)),
            outcome(SettingsOwnerWriteOutcome::Rejected),
            "{name}"
        );
    }
    assert_eq!(scope.writes(), 0);
    assert_eq!(scope.current(), before);
}

#[test]
fn unsupported_values_are_rejected() {
    // Valid containers whose locale or theme this version cannot read.
    for (from, to) in [("ja-JP", "xx-XX"), ("dark", "blue")] {
        let bytes = first(Locale::JaJp, ThemeMode::Dark);
        let payload = String::from_utf8(bytes[32..].to_vec()).unwrap();
        let mut changed = bytes[..32].to_vec();
        changed.extend_from_slice(payload.replace(from, to).as_bytes());
        let checksum = crc32c(&changed[32..]);
        changed[28..32].copy_from_slice(&checksum.to_le_bytes());
        assert!(codec::decode(&changed).is_ok());
        let mut scope = Scope::new(None);
        assert_eq!(
            replace_snapshot(&mut scope, None, &changed),
            SettingsOwnerWriteOutcome::Rejected,
            "{to}"
        );
        assert_eq!(scope.writes(), 0);
    }
}

#[test]
fn existing_profile_choices_can_change_without_replacing_legacy_display_fields() {
    use codec::ProfileChoiceUpdate;
    use nagi_settings_watch_contract::ModelPreference;

    fn fixture(revision: u64, payload: &[u8]) -> Vec<u8> {
        let mut bytes = first(Locale::EnUs, ThemeMode::Light);
        bytes.truncate(32);
        bytes[16..24].copy_from_slice(&revision.to_le_bytes());
        bytes[24..28].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes[28..32].copy_from_slice(&crc32c(payload).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    let old = fixture(1, br#"{"schema":1,"theme":"old-value","future":true}"#);
    let replacement_with_other_change = fixture(
        2,
        br#"{"schema":1,"theme":"old-value","future":false,"notifications_enabled":true}"#,
    );
    let replacement_with_two_choices = fixture(
        2,
        br#"{"schema":1,"theme":"old-value","future":true,"notification_focus":true,"notifications_enabled":true}"#,
    );
    for update in [
        ProfileChoiceUpdate::Notifications(true),
        ProfileChoiceUpdate::Model(ModelPreference::Lite),
        ProfileChoiceUpdate::NotificationFocus(true),
    ] {
        let mut scope = Scope::new(Some(snapshot(1, old.clone())));
        assert_eq!(
            replace_snapshot(&mut scope, Some(1), &replacement_with_other_change),
            SettingsOwnerWriteOutcome::Rejected
        );
        assert_eq!(
            replace_snapshot(&mut scope, Some(1), &replacement_with_two_choices),
            SettingsOwnerWriteOutcome::Rejected
        );
        assert_eq!(scope.writes(), 0);
        let (_, next) =
            codec::encode_update(Some(&old), Locale::JaJp, ThemeMode::Dark, Some(update)).unwrap();
        assert_eq!(
            replace_snapshot(&mut scope, Some(1), &next),
            SettingsOwnerWriteOutcome::Applied { revision: 2 }
        );
        assert_eq!(scope.current().unwrap().bytes, next);
        assert_eq!(
            replace_snapshot(&mut scope, Some(1), &next),
            SettingsOwnerWriteOutcome::Conflict {
                current_revision: Some(2)
            }
        );
        assert_eq!(scope.writes(), 1);
    }
}

fn crc32c(payload: &[u8]) -> u32 {
    !payload.iter().fold(!0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0x82f6_3b78 & 0_u32.wrapping_sub(crc & 1))
        })
    })
}

#[test]
fn write_results_keep_their_meaning() {
    let old = first(Locale::EnUs, ThemeMode::Light);
    let next = encode_replacement(Some(&old), Locale::JaJp, ThemeMode::Dark)
        .unwrap()
        .1;
    for (fault, expected, writes) in [
        (Fault::NotApplied, SettingsOwnerWriteOutcome::NotApplied, 1),
        (Fault::Unknown, SettingsOwnerWriteOutcome::OutcomeUnknown, 1),
        (Fault::ScopeBefore, SettingsOwnerWriteOutcome::NotApplied, 0),
        // Storage ran, so the result cannot be called "not applied".
        (
            Fault::ScopeAfter,
            SettingsOwnerWriteOutcome::OutcomeUnknown,
            1,
        ),
    ] {
        let mut scope = Scope::new(Some(snapshot(1, old.clone()))).fail(fault);
        assert_eq!(replace_snapshot(&mut scope, Some(1), &next), expected);
        assert_eq!(scope.writes(), writes);
    }

    // The storage operation can stop before writing, or the scope can
    // fail after the write. Neither outcome enters the confirmed queue.
    for (fault, stored) in [(Fault::Unknown, &old), (Fault::ScopeAfter, &next)] {
        let unknown = Scope::new(Some(snapshot(1, old.clone()))).fail(fault);
        let mut served = serve_scope(&unknown);
        assert_eq!(
            served.ask(&replace(Some(1), &next)),
            outcome(SettingsOwnerWriteOutcome::OutcomeUnknown)
        );
        assert!(served.committed.try_recv().is_err());
        assert_eq!(&unknown.current().unwrap().bytes, stored);
        served.close();
    }

    // Another writer got there first.
    let mut scope = Scope::new(Some(snapshot(3, old.clone())));
    assert_eq!(
        replace_snapshot(&mut scope, Some(1), &next),
        SettingsOwnerWriteOutcome::Conflict {
            current_revision: Some(3)
        }
    );
    let mut scope = Scope::new(None);
    assert_eq!(
        replace_snapshot(&mut scope, Some(1), &next),
        SettingsOwnerWriteOutcome::Conflict {
            current_revision: None
        }
    );
    for fault in [Fault::Read, Fault::ScopeBefore, Fault::ScopeAfter] {
        let mut scope = Scope::new(Some(snapshot(1, old.clone()))).fail(fault);
        assert_eq!(
            read_snapshot(&mut scope),
            SettingsOwnerReply::ReadUnavailable
        );
    }
}

#[test]
fn a_lost_session_or_child_never_gets_an_applied_reply() {
    for lose_session in [true, false] {
        let scope = Scope::new(None);
        let mut served = serve_scope(&scope);
        let session = served.session.clone();
        let mut child = served.child.try_clone().unwrap();
        let scope = scope.during_write(move || {
            if lose_session {
                session.end();
            } else {
                child.write_all(b"exit").unwrap();
            }
        });
        let bytes = first(Locale::JaJp, ThemeMode::Dark);
        served.send(&replace(None, &bytes));
        assert!(served.reply().is_err(), "lose_session {lose_session}");
        served.close();
        // The write itself did happen; only its result is unknown to the app.
        assert_eq!(scope.current(), Some(snapshot(1, bytes)));
    }
}

#[test]
fn closing_during_a_save_waits_for_its_result() {
    let scope = Scope::new(None);
    let mut served = serve_scope(&scope);
    let (writing, started) = sync_channel(1);
    let (release, released) = sync_channel::<()>(1);
    let scope = scope.during_write(move || {
        writing.send(()).unwrap();
        released.recv().unwrap();
    });
    let bytes = first(Locale::JaJp, ThemeMode::Dark);
    served.send(&replace(None, &bytes));
    started.recv_timeout(Duration::from_secs(10)).unwrap();

    // Escape: PID 1 stops the worker, then waits for it.
    served.worker.stop();
    let finish = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        release.send(()).unwrap();
    });
    served.close();
    assert_eq!(scope.current(), Some(snapshot(1, bytes)));
    assert!(served.reply().is_err());
    finish.join().unwrap();
}

#[test]
fn the_stored_locale_is_mirrored() {
    let scope = Scope::new(Some(snapshot(1, first(Locale::JaJp, ThemeMode::Dark))));
    let mut served = serve_scope(&scope);
    served.send(&SettingsOwnerRequest::MirrorStoredLocale);
    let mut mirrored = None;
    served
        .mirrors
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .complete(|locale| {
            mirrored = Some(locale);
            Ok(())
        });
    assert_eq!(mirrored, Some(Locale::JaJp));
    assert_eq!(
        served.reply().unwrap(),
        SettingsOwnerReply::Mirrored {
            locale: "ja-JP".into()
        }
    );

    served.send(&SettingsOwnerRequest::MirrorStoredLocale);
    served
        .mirrors
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .complete(|_| Err(io::ErrorKind::StorageFull.into()));
    assert_eq!(served.reply().unwrap(), SettingsOwnerReply::MirrorFailed);
    // The channel still works after a failed copy.
    assert!(matches!(
        served.ask(&SettingsOwnerRequest::Read),
        SettingsOwnerReply::Snapshot { snapshot: Some(_) }
    ));
}

#[test]
fn nothing_is_mirrored_without_a_valid_stored_locale() {
    let bytes = first(Locale::JaJp, ThemeMode::Dark);
    for (name, current, fault) in [
        ("missing", None, Fault::None),
        ("damaged", Some(snapshot(1, vec![0; 40])), Fault::None),
        (
            "other revision",
            Some(snapshot(2, bytes.clone())),
            Fault::None,
        ),
        ("unreadable", Some(snapshot(1, bytes)), Fault::Read),
    ] {
        let scope = Scope::new(current).fail(fault);
        let mut served = serve_scope(&scope);
        assert_eq!(
            served.ask(&SettingsOwnerRequest::MirrorStoredLocale),
            SettingsOwnerReply::MirrorFailed,
            "{name}"
        );
        assert!(served.mirrors.try_recv().is_err(), "{name}");
    }
}

#[test]
fn a_timed_out_locale_copy_does_not_write_when_desktop_catches_up() {
    let scope = Scope::new(Some(snapshot(1, first(Locale::JaJp, ThemeMode::Dark))));
    let mut served = serve_scope(&scope);
    served.send(&SettingsOwnerRequest::MirrorStoredLocale);
    let request = served
        .mirrors
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    assert_eq!(served.reply().unwrap(), SettingsOwnerReply::MirrorFailed);

    let mut saved = Locale::EnUs;
    request.complete(|locale| {
        saved = locale;
        Ok(())
    });
    assert_eq!(saved, Locale::EnUs);
}

#[test]
fn a_locale_copy_started_before_the_deadline_has_no_definite_timeout_reply() {
    let scope = Scope::new(Some(snapshot(1, first(Locale::JaJp, ThemeMode::Dark))));
    let mut served = serve_scope(&scope);
    served.send(&SettingsOwnerRequest::MirrorStoredLocale);
    let request = served
        .mirrors
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let (started, running) = sync_channel(0);
    let (finish, finish_rx) = sync_channel(0);
    let desktop = thread::spawn(move || {
        request.complete(|_| {
            started.send(()).unwrap();
            finish_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(())
        });
    });
    running.recv_timeout(Duration::from_secs(10)).unwrap();
    let reply = served.reply();
    finish.send(()).unwrap();
    desktop.join().unwrap();
    assert!(reply.is_err());
}

#[test]
fn a_closing_desktop_does_not_leave_a_mirror_waiting() {
    let scope = Scope::new(Some(snapshot(1, first(Locale::JaJp, ThemeMode::Dark))));
    // The Desktop loop has ended, so nothing takes requests any more.
    let mut served = serve_scope(&scope);
    let (_, gone) = sync_channel(1);
    drop(std::mem::replace(&mut served.mirrors, gone));
    assert_eq!(
        served.ask(&SettingsOwnerRequest::MirrorStoredLocale),
        SettingsOwnerReply::MirrorFailed
    );

    let mut served = serve_scope(&scope);
    served.send(&SettingsOwnerRequest::MirrorStoredLocale);
    let _held = served
        .mirrors
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    let start = Instant::now();
    served.close();
    assert!(start.elapsed() < MIRROR_BUDGET);
}

#[test]
fn malformed_requests_close_the_channel() {
    let scope = Scope::new(None);
    let mut served = serve_scope(&scope);
    served.app.write_all(&[0, 0, 0, 2, b'{', b'}']).unwrap();
    assert!(served.reply().is_err());
    assert_eq!(scope.writes(), 0);
}
