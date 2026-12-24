//! Client for the Settings child's exclusive, owner-bound snapshot channel.

use std::{cell::RefCell, io, os::unix::net::UnixStream, rc::Rc};

use nagi_localization::Locale;
use nagi_model::ObjectId;
use nagi_persistence_contract::{ConditionalWriteOutcome, Revision, Snapshot, SnapshotStorage};
use nagi_settings_owner_channel::{
    read_reply, write_request, SettingsOwnerReply, SettingsOwnerRequest, SettingsOwnerWriteOutcome,
    WireSnapshot, MAX_SNAPSHOT_BYTES,
};

use crate::settings_store::{
    preferences::{SettingsSnapshotScope, SettingsStore},
    runtime::PreferencesPersistence,
};

// The channel carries no ObjectId; the enclosing PID 1 worker binds it to
// the one Settings snapshot authorized for this child.
const CHANNEL_KEY: ObjectId = ObjectId(0);

pub(crate) type SharedSettingsOwnerClient = Rc<RefCell<SettingsOwnerClient>>;

pub(crate) fn shared_client(stream: UnixStream) -> SharedSettingsOwnerClient {
    Rc::new(RefCell::new(SettingsOwnerClient::new(stream)))
}

pub(crate) struct SettingsOwnerClient {
    stream: UnixStream,
    poisoned: bool,
}

impl SettingsOwnerClient {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            poisoned: false,
        }
    }

    fn exchange(&mut self, request: &SettingsOwnerRequest) -> io::Result<SettingsOwnerReply> {
        if self.poisoned {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Settings owner channel is unusable after a transport error",
            ));
        }
        let reply =
            write_request(&mut self.stream, request).and_then(|()| read_reply(&mut self.stream));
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
            SettingsOwnerWriteOutcome::OutcomeUnknown => self.uncertain(
                "Settings owner could not determine whether the replacement took effect",
            ),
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
}

fn snapshot_from_wire(snapshot: WireSnapshot) -> io::Result<Snapshot> {
    let revision = Revision::new(snapshot.revision)
        .ok_or_else(|| invalid_reply("Settings snapshot has an invalid revision"))?;
    Ok(Snapshot::new(revision, snapshot.bytes))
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
}
