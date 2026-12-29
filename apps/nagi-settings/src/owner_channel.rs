//! Client for the Settings child's exclusive, owner-bound snapshot channel.

use std::{
    cell::RefCell,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    rc::Rc,
    time::{Duration, Instant},
};

use nagi_localization::Locale;
use nagi_model::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};
use nagi_settings_owner_channel::{
    read_reply, write_request, SettingsOwnerReply, SettingsOwnerRequest, SettingsOwnerWriteOutcome,
    WireSnapshot, MAX_SNAPSHOT_BYTES,
};

use crate::settings_store::{
    codec::ProfileChoiceUpdate,
    panel::ProfileChoices,
    preferences::{PreferencesError, SettingsSnapshotScope, SettingsStore},
    runtime::PreferencesPersistence,
};

// The channel carries no ObjectId; the enclosing PID 1 worker binds it to
// the one Settings snapshot authorized for this child.
const CHANNEL_KEY: ObjectId = ObjectId(0);
const OWNER_ROUND_TRIP_BUDGET: Duration = Duration::from_secs(2);

pub(crate) type SharedSettingsOwnerClient = Rc<RefCell<SettingsOwnerClient>>;

pub(crate) fn shared_client(stream: UnixStream) -> SharedSettingsOwnerClient {
    Rc::new(RefCell::new(SettingsOwnerClient::new(stream)))
}

pub(crate) struct SettingsOwnerClient {
    stream: UnixStream,
    poisoned: bool,
    round_trip_budget: Duration,
}

impl SettingsOwnerClient {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            poisoned: false,
            round_trip_budget: OWNER_ROUND_TRIP_BUDGET,
        }
    }

    fn exchange(&mut self, request: &SettingsOwnerRequest) -> io::Result<SettingsOwnerReply> {
        if self.poisoned {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Settings owner channel is unusable after a transport error",
            ));
        }
        let mut exchange = DeadlineIo {
            stream: &self.stream,
            deadline: Instant::now() + self.round_trip_budget,
        };
        let reply = write_request(&mut exchange, request)
            .and_then(|()| read_reply(&mut exchange))
            .and_then(|reply| {
                exchange.remaining()?;
                Ok(reply)
            });
        if reply.is_err() {
            // A partial request, reply, or EOF leaves framing uncertain. Never
            // retry a write on this connection.
            self.poisoned = true;
        }
        reply
    }

    fn read_snapshot(&mut self) -> io::Result<Option<Snapshot>> {
        match self.exchange(&SettingsOwnerRequest::Read)? {
            SettingsOwnerReply::Snapshot { snapshot } => {
                snapshot.map(snapshot_from_wire).transpose()
            }
            SettingsOwnerReply::ReadUnavailable => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Settings snapshot read is unavailable",
            )),
            _ => {
                self.poisoned = true;
                Err(invalid_reply("Read returned a non-read reply"))
            }
        }
    }

    fn compare_and_replace(
        &mut self,
        expected_revision: Option<Revision>,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<io::Error> {
        if bytes.len() > MAX_SNAPSHOT_BYTES {
            return ConditionalWriteOutcome::NotApplied {
                error: invalid_request("Settings snapshot exceeds the channel bound"),
            };
        }
        if self.poisoned {
            return ConditionalWriteOutcome::OutcomeUnknown {
                error: invalid_reply("Settings owner channel was already unusable"),
            };
        }
        let request = SettingsOwnerRequest::Replace {
            expected_revision: expected_revision.map(Revision::get),
            bytes: bytes.to_vec(),
        };
        let reply = match self.exchange(&request) {
            Ok(reply) => reply,
            Err(_) => {
                return ConditionalWriteOutcome::OutcomeUnknown {
                    error: invalid_reply("Settings owner write outcome is unknown"),
                }
            }
        };
        let SettingsOwnerReply::WriteOutcome { outcome } = reply else {
            self.poisoned = true;
            return ConditionalWriteOutcome::OutcomeUnknown {
                error: invalid_reply("Replace returned a non-write reply"),
            };
        };
        match outcome {
            SettingsOwnerWriteOutcome::Applied { revision } => match Revision::new(revision) {
                Some(revision) => ConditionalWriteOutcome::Applied { revision },
                None => self.uncertain("Applied returned an invalid revision"),
            },
            SettingsOwnerWriteOutcome::Conflict { current_revision } => {
                let current_revision = match current_revision {
                    Some(revision) => match Revision::new(revision) {
                        Some(revision) => Some(revision),
                        None => return self.uncertain("Conflict returned an invalid revision"),
                    },
                    None => None,
                };
                ConditionalWriteOutcome::Conflict { current_revision }
            }
            SettingsOwnerWriteOutcome::Rejected | SettingsOwnerWriteOutcome::NotApplied => {
                ConditionalWriteOutcome::NotApplied {
                    error: invalid_request("Settings owner rejected the replacement"),
                }
            }
            SettingsOwnerWriteOutcome::OutcomeUnknown => ConditionalWriteOutcome::OutcomeUnknown {
                error: io::Error::other(
                    "Settings owner could not determine whether the replacement took effect",
                ),
            },
        }
    }

    fn mirror_stored_locale(&mut self) -> io::Result<String> {
        match self.exchange(&SettingsOwnerRequest::MirrorStoredLocale)? {
            SettingsOwnerReply::Mirrored { locale } => Ok(locale),
            SettingsOwnerReply::MirrorFailed => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Settings stored locale mirror failed",
            )),
            _ => {
                self.poisoned = true;
                Err(invalid_reply(
                    "MirrorStoredLocale returned a non-mirror reply",
                ))
            }
        }
    }

    fn uncertain(&mut self, message: &'static str) -> ConditionalWriteOutcome<io::Error> {
        self.poisoned = true;
        ConditionalWriteOutcome::OutcomeUnknown {
            error: invalid_reply(message),
        }
    }
}

pub(crate) fn mirror_locale(
    client: &SharedSettingsOwnerClient,
    expected: Locale,
) -> io::Result<()> {
    let mut client = client
        .try_borrow_mut()
        .map_err(|_| invalid_request("Settings owner channel is already in use"))?;
    let returned = client.mirror_stored_locale()?;
    if Locale::parse(&returned) == Some(expected) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Settings owner mirrored a different locale",
        ))
    }
}

struct OwnerChannelSnapshotStorage {
    client: SharedSettingsOwnerClient,
}

impl SnapshotStorage for OwnerChannelSnapshotStorage {
    type Error = io::Error;

    fn read(&self, _key: ObjectId) -> Result<Option<Snapshot>, Self::Error> {
        self.client
            .try_borrow_mut()
            .map_err(|_| invalid_request("Settings owner channel is already in use"))?
            .read_snapshot()
    }

    fn compare_and_replace(
        &mut self,
        _key: ObjectId,
        expected_revision: Option<Revision>,
        bytes: &[u8],
    ) -> ConditionalWriteOutcome<Self::Error> {
        let Ok(mut client) = self.client.try_borrow_mut() else {
            return ConditionalWriteOutcome::NotApplied {
                error: invalid_request("Settings owner channel is already in use"),
            };
        };
        client.compare_and_replace(expected_revision, bytes)
    }
}

struct OwnerChannelSettingsScope {
    client: SharedSettingsOwnerClient,
}

impl SettingsSnapshotScope for OwnerChannelSettingsScope {
    type StorageError = io::Error;
    type ScopeError = io::Error;

    fn with_settings_storage<R, F>(&mut self, operation: F) -> Result<R, Self::ScopeError>
    where
        F: FnOnce(ObjectId, &mut dyn SnapshotStorage<Error = Self::StorageError>) -> R,
    {
        let mut storage = OwnerChannelSnapshotStorage {
            client: Rc::clone(&self.client),
        };
        Ok(operation(CHANNEL_KEY, &mut storage))
    }
}

pub(crate) struct OwnerChannelSettingsProvider {
    store: SettingsStore<OwnerChannelSettingsScope>,
}

impl OwnerChannelSettingsProvider {
    pub(crate) fn new(client: SharedSettingsOwnerClient) -> Self {
        Self {
            store: SettingsStore::new(OwnerChannelSettingsScope { client }),
        }
    }
}

impl PreferencesPersistence for OwnerChannelSettingsProvider {
    fn reload(
        &mut self,
    ) -> Result<
        crate::settings_store::preferences::ReadPreferences,
        crate::settings_store::preferences::PreferencesError,
    > {
        self.store.reload()
    }

    fn save(
        &mut self,
        preferences: crate::settings_store::preferences::Preferences,
    ) -> Result<
        nagi_persistence_contract::Revision,
        crate::settings_store::preferences::PreferencesError,
    > {
        self.store.save(preferences)
    }

    fn profile_choices(&self, fallback: Locale) -> Option<ProfileChoices> {
        self.store.profile_choices(fallback)
    }

    fn save_profile_choice(
        &mut self,
        fallback: Locale,
        choice: ProfileChoiceUpdate,
    ) -> Result<Revision, PreferencesError> {
        self.store.save_profile_choice(fallback, choice)
    }
}

fn snapshot_from_wire(snapshot: WireSnapshot) -> io::Result<Snapshot> {
    let revision = Revision::new(snapshot.revision)
        .ok_or_else(|| invalid_reply("Settings snapshot has an invalid revision"))?;
    Ok(Snapshot::new(revision, snapshot.bytes))
}

// Each short read or write spends part of the same exchange deadline.
struct DeadlineIo<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl DeadlineIo<'_> {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .map(|remaining| remaining.max(Duration::from_micros(1)))
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for DeadlineIo<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self.stream.set_read_timeout(Some(self.remaining()?)) {
            // macOS can reject timeout setup on a disconnected socket that
            // still has buffered data. Reading it can return data or EOF.
            Err(error)
                if cfg!(target_os = "macos")
                    && error.kind() == io::ErrorKind::InvalidInput
                    && self.stream.peer_addr().is_err_and(|error| {
                        matches!(
                            error.kind(),
                            io::ErrorKind::InvalidInput | io::ErrorKind::NotConnected
                        )
                    }) => {}
            result => result?,
        }
        self.stream.read(bytes)
    }
}

impl Write for DeadlineIo<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn invalid_reply(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn invalid_request(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_store::preferences::{Preferences, ReadPreferences};
    use nagi_settings_owner_channel::{read_request, write_reply};
    use nagi_ui::ThemeMode;
    use std::net::Shutdown;
    use std::thread;

    fn serve(mut stream: UnixStream, stored: &mut Option<WireSnapshot>) {
        while let Ok(request) = read_request(&mut stream) {
            let reply = match request {
                SettingsOwnerRequest::Read => SettingsOwnerReply::Snapshot {
                    snapshot: stored.clone(),
                },
                SettingsOwnerRequest::Replace {
                    expected_revision,
                    bytes,
                } => {
                    let current = stored.as_ref().map(|snapshot| snapshot.revision);
                    if expected_revision != current {
                        SettingsOwnerReply::WriteOutcome {
                            outcome: SettingsOwnerWriteOutcome::Conflict {
                                current_revision: current,
                            },
                        }
                    } else {
                        let revision = current.unwrap_or(0) + 1;
                        *stored = Some(WireSnapshot { revision, bytes });
                        SettingsOwnerReply::WriteOutcome {
                            outcome: SettingsOwnerWriteOutcome::Applied { revision },
                        }
                    }
                }
                SettingsOwnerRequest::MirrorStoredLocale => SettingsOwnerReply::Mirrored {
                    locale: "ja-JP".into(),
                },
            };
            write_reply(&mut stream, &reply).expect("serve one Settings owner reply");
        }
    }

    fn storage(stream: UnixStream) -> OwnerChannelSnapshotStorage {
        OwnerChannelSnapshotStorage {
            client: shared_client(stream),
        }
    }

    #[test]
    fn settings_owner_channel_saves_japanese_dark_and_reopens_it() {
        let (first_client, first_owner) = UnixStream::pair().expect("first socketpair");
        let (second_client, second_owner) = UnixStream::pair().expect("second socketpair");
        let server = thread::spawn(move || {
            let mut stored = None;
            serve(first_owner, &mut stored);
            serve(second_owner, &mut stored);
        });

        let preferences = Preferences {
            locale: Locale::JaJp,
            theme: ThemeMode::Dark,
        };
        let first_channel = shared_client(first_client);
        let mut first = OwnerChannelSettingsProvider::new(Rc::clone(&first_channel));
        assert_eq!(first.reload(), Ok(ReadPreferences::Missing));
        assert_eq!(
            first.save(preferences).expect("save through owner").get(),
            1
        );
        mirror_locale(&first_channel, Locale::JaJp).expect("mirror saved locale");
        drop(first);
        drop(first_channel);

        let second_channel = shared_client(second_client);
        let mut second = OwnerChannelSettingsProvider::new(Rc::clone(&second_channel));
        assert_eq!(
            second.reload(),
            Ok(ReadPreferences::Restored {
                preferences,
                invalid_locale: false,
                invalid_theme: false,
            })
        );
        drop(second);
        drop(second_channel);
        server.join().expect("owner server thread");
    }

    #[test]
    fn profile_choices_survive_reopening_the_settings_owner_channel() {
        use nagi_settings_watch_contract::ModelPreference;

        let (client, owner) = UnixStream::pair().unwrap();
        let (reopen, next_owner) = UnixStream::pair().unwrap();
        let server = thread::spawn(move || {
            let mut saved = None;
            serve(owner, &mut saved);
            serve(next_owner, &mut saved);
        });
        let mut provider = OwnerChannelSettingsProvider::new(shared_client(client));
        provider.reload().unwrap();
        assert_eq!(
            provider.profile_choices(Locale::JaJp),
            Some(ProfileChoices {
                notification_focus: false,
                notifications: false,
                model: ModelPreference::Automatic,
            })
        );
        provider
            .save_profile_choice(Locale::JaJp, ProfileChoiceUpdate::Notifications(true))
            .unwrap();
        provider
            .save_profile_choice(
                Locale::EnUs,
                ProfileChoiceUpdate::Model(ModelPreference::Lite),
            )
            .unwrap();
        // The two existing settings create an older snapshot without focus.
        provider.reload().unwrap();
        assert_eq!(
            provider.profile_choices(Locale::EnUs),
            Some(ProfileChoices {
                notification_focus: false,
                notifications: true,
                model: ModelPreference::Lite,
            })
        );
        provider
            .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::NotificationFocus(true))
            .unwrap();
        drop(provider);

        let mut provider = OwnerChannelSettingsProvider::new(shared_client(reopen));
        provider.reload().unwrap();
        assert_eq!(
            provider.profile_choices(Locale::EnUs),
            Some(ProfileChoices {
                notification_focus: true,
                notifications: true,
                model: ModelPreference::Lite,
            })
        );
        provider
            .save_profile_choice(Locale::EnUs, ProfileChoiceUpdate::NotificationFocus(false))
            .unwrap();
        provider.reload().unwrap();
        assert_eq!(
            provider.profile_choices(Locale::EnUs),
            Some(ProfileChoices {
                notification_focus: false,
                notifications: true,
                model: ModelPreference::Lite,
            })
        );
        drop(provider);
        server.join().unwrap();
    }

    #[test]
    fn outcome_unknown_keeps_owner_channel_open_for_an_explicit_reload() {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        let server = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Read)
            ));
            write_reply(&mut owner, &SettingsOwnerReply::Snapshot { snapshot: None })
                .expect("initial snapshot reply");

            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Replace { .. })
            ));
            write_reply(
                &mut owner,
                &SettingsOwnerReply::WriteOutcome {
                    outcome: SettingsOwnerWriteOutcome::OutcomeUnknown,
                },
            )
            .expect("unknown outcome reply");

            let read_after_unknown = read_request(&mut owner);
            if matches!(read_after_unknown, Ok(SettingsOwnerRequest::Read)) {
                write_reply(&mut owner, &SettingsOwnerReply::Snapshot { snapshot: None })
                    .expect("reloaded snapshot reply");
            }
            matches!(read_after_unknown, Ok(SettingsOwnerRequest::Read))
        });

        let channel = shared_client(client);
        let mut settings = OwnerChannelSettingsProvider::new(Rc::clone(&channel));
        assert_eq!(settings.reload(), Ok(ReadPreferences::Missing));
        assert!(settings
            .save(Preferences {
                locale: Locale::JaJp,
                theme: ThemeMode::Dark,
            })
            .is_err());
        let reloaded = settings.reload();
        drop(settings);
        drop(channel);

        assert!(server.join().expect("owner server thread"));
        assert_eq!(reloaded, Ok(ReadPreferences::Missing));
    }

    #[test]
    fn settings_owner_reads_the_final_buffered_reply_after_the_peer_closes() {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        write_reply(&mut owner, &SettingsOwnerReply::Snapshot { snapshot: None }).unwrap();
        drop(owner);

        let mut exchange = DeadlineIo {
            stream: &client,
            deadline: Instant::now() + Duration::from_secs(2),
        };
        assert!(matches!(
            read_reply(&mut exchange).unwrap(),
            SettingsOwnerReply::Snapshot { snapshot: None }
        ));
    }

    #[test]
    fn settings_owner_deadline_applies_across_a_split_reply() {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        owner
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let server = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Read)
            ));
            let mut reply = Vec::new();
            write_reply(&mut reply, &SettingsOwnerReply::Snapshot { snapshot: None }).unwrap();
            thread::sleep(Duration::from_millis(130));
            owner.write_all(&reply[..2]).unwrap();
            thread::sleep(Duration::from_millis(130));
            owner.write_all(&reply[2..]).unwrap();
        });

        let mut client = SettingsOwnerClient::new(client);
        client.round_trip_budget = Duration::from_millis(200);
        let result = client.read_snapshot();
        server.join().unwrap();
        assert!(matches!(
            result.unwrap_err().kind(),
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        ));
        assert_eq!(
            client.read_snapshot().unwrap_err().kind(),
            io::ErrorKind::ConnectionAborted
        );
    }

    #[test]
    fn partial_write_reply_poisoning_prevents_a_retry() {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        let server = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Replace { .. })
            ));
            owner.write_all(&[0, 0]).expect("partial reply");
            owner.shutdown(Shutdown::Write).expect("close reply stream");
            owner
                .set_read_timeout(Some(Duration::from_millis(200)))
                .expect("set owner read timeout");
            let mut next = [0; 1];
            io::ErrorKind::WouldBlock
                == owner
                    .read_exact(&mut next)
                    .expect_err("client must not send another request")
                    .kind()
        });

        let mut storage = storage(client);
        assert!(matches!(
            storage.compare_and_replace(CHANNEL_KEY, None, b"snapshot"),
            ConditionalWriteOutcome::OutcomeUnknown { .. }
        ));
        assert_eq!(
            storage
                .read(CHANNEL_KEY)
                .expect_err("poisoned channel rejects reads")
                .kind(),
            io::ErrorKind::ConnectionAborted
        );
        assert!(server.join().expect("owner server thread"));
    }

    #[test]
    fn unexpected_write_reply_poisoning_prevents_further_requests() {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        let server = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Replace { .. })
            ));
            write_reply(&mut owner, &SettingsOwnerReply::Snapshot { snapshot: None })
                .expect("wrong reply type");
            owner
                .set_read_timeout(Some(Duration::from_millis(200)))
                .expect("set owner read timeout");
            let mut next = [0; 1];
            io::ErrorKind::WouldBlock
                == owner
                    .read_exact(&mut next)
                    .expect_err("client must not send another request")
                    .kind()
        });

        let mut storage = storage(client);
        assert!(matches!(
            storage.compare_and_replace(CHANNEL_KEY, None, b"snapshot"),
            ConditionalWriteOutcome::OutcomeUnknown { .. }
        ));
        assert_eq!(
            storage
                .read(CHANNEL_KEY)
                .expect_err("poisoned channel rejects reads")
                .kind(),
            io::ErrorKind::ConnectionAborted
        );
        assert!(server.join().expect("owner server thread"));
    }

    fn assert_write_outcome_keeps_channel_open(
        outcome: SettingsOwnerWriteOutcome,
        check: impl FnOnce(&ConditionalWriteOutcome<io::Error>),
    ) {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        let server = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Replace { .. })
            ));
            write_reply(&mut owner, &SettingsOwnerReply::WriteOutcome { outcome })
                .expect("write outcome reply");
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::Read)
            ));
            write_reply(&mut owner, &SettingsOwnerReply::Snapshot { snapshot: None })
                .expect("follow-up snapshot reply");
        });

        let mut storage = storage(client);
        let outcome = storage.compare_and_replace(CHANNEL_KEY, None, b"snapshot");
        check(&outcome);
        assert_eq!(
            storage.read(CHANNEL_KEY).expect("channel remains readable"),
            None
        );
        drop(storage);
        server.join().expect("owner server thread");
    }

    #[test]
    fn rejected_and_not_applied_write_replies_keep_the_channel_open() {
        for outcome in [
            SettingsOwnerWriteOutcome::Rejected,
            SettingsOwnerWriteOutcome::NotApplied,
        ] {
            assert_write_outcome_keeps_channel_open(outcome, |reply| {
                assert!(matches!(reply, ConditionalWriteOutcome::NotApplied { .. }));
            });
        }
    }

    #[test]
    fn conflict_write_reply_keeps_the_channel_open() {
        assert_write_outcome_keeps_channel_open(
            SettingsOwnerWriteOutcome::Conflict {
                current_revision: Some(7),
            },
            |reply| {
                assert!(matches!(
                    reply,
                    ConditionalWriteOutcome::Conflict {
                        current_revision: Some(revision),
                    } if revision.get() == 7
                ));
            },
        );
    }

    #[test]
    fn mismatched_mirrored_locale_is_rejected() {
        let (client, mut owner) = UnixStream::pair().expect("socketpair");
        let server = thread::spawn(move || {
            assert!(matches!(
                read_request(&mut owner),
                Ok(SettingsOwnerRequest::MirrorStoredLocale)
            ));
            write_reply(
                &mut owner,
                &SettingsOwnerReply::Mirrored {
                    locale: "en-US".into(),
                },
            )
            .expect("mismatched locale reply");
        });

        let channel = shared_client(client);
        assert_eq!(
            mirror_locale(&channel, Locale::JaJp)
                .expect_err("mismatched locale must fail")
                .kind(),
            io::ErrorKind::InvalidData
        );
        drop(channel);
        server.join().expect("owner server thread");
    }
}
