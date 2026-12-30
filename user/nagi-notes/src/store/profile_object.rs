use super::{same_candidate, summary, validate_candidate, NoteStore, StoreError};
use crate::domain::{NoteDocument, NoteSummary, Timestamp};
use crate::identity::HostObjectIdSource;
use crate::markdown::{decode_stored, encode_stored, encode_stored_checked};
use nagi_model::ObjectId;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Mutex;

const INDEX_MAGIC: &[u8] = b"NAGI-PROFILE-NOTES\0\x01";
const MAX_INDEX_BYTES: usize = 64 * 1024 * 1024;
const MAX_INDEX_RECORDS: usize = 16_384;

/// One operation-scoped view of the profile's reserved Notes object.
/// Implementations must not expose its underlying descriptor.
pub trait NotesObjectIo {
    fn read(&mut self) -> Result<Vec<u8>, StoreError>;
    fn write(&mut self, bytes: &[u8]) -> Result<(), StoreError>;
    fn confirm_directory_sync(&mut self) -> Result<(), StoreError>;

    /// Initialize only when the owner explicitly permits the first index.
    /// Existing contents must be passed to `validate` before they are kept.
    fn initialize(
        &mut self,
        empty_index: &[u8],
        validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError>;
}

/// C3 supplies an owner-issued object capability. Each callback encloses one
/// complete Notes operation in the issuer's live Session effect gate.
pub trait NotesObjectAccess: Send + Sync {
    fn with_notes_object<R>(
        &self,
        operation: impl FnOnce(&mut dyn NotesObjectIo) -> Result<R, StoreError>,
    ) -> Result<R, StoreError>;

    fn initialize_notes_object(
        &self,
        empty_index: &[u8],
        validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        self.with_notes_object(|object| object.initialize(empty_index, validate))
    }
}

/// Durable NoteStore backed by the single ObjectId reserved by the profile
/// volume owner. Read-modify-write commits stay within one provider callback.
pub struct ProfileNotesObjectStore<P> {
    provider: P,
    /// Held for one operation at a time. The same bytes always pass the same
    /// checks, so the digest of the object that passed them last spares the
    /// next operation from checking every saved revision again. No text of any
    /// note is kept between operations.
    gate: Mutex<Option<ObjectDigest>>,
}

type ObjectDigest = [u8; 32];

fn object_digest(bytes: &[u8]) -> ObjectDigest {
    Sha256::digest(bytes).into()
}

impl<P> ProfileNotesObjectStore<P> {
    pub fn new(provider: P) -> Self {
        Self {
            provider,
            gate: Mutex::new(None),
        }
    }
}

impl<P: NotesObjectAccess> ProfileNotesObjectStore<P> {
    /// Validate and initialize the owner's reserved object before serving the
    /// app. An existing malformed index is rejected and never replaced.
    pub fn ensure_initialized(&self) -> Result<(), StoreError> {
        let mut checked = self
            .gate
            .lock()
            .map_err(|_| StoreError::Io("profile Notes store lock poisoned".to_owned()))?;
        let mut validate =
            |bytes: &[u8]| ProfileNotesIndex::decode_checked(bytes, &mut checked).map(|_| ());
        self.provider
            .initialize_notes_object(&empty_profile_notes_object(), &mut validate)
    }

    /// Restore one saved revision as a new revision of the same live note.
    /// The existing current revision remains available as the recovery point.
    pub fn restore_saved_revision(
        &self,
        id: ObjectId,
        saved_revision: u64,
        expected_revision: u64,
        restored_at: Timestamp,
    ) -> Result<NoteDocument, StoreError> {
        self.with_index(|index, object, checked| {
            let history = index.histories.get(&id.0).ok_or(StoreError::Unavailable)?;
            let current = history.last().ok_or(StoreError::Unavailable)?;
            if current.revision != expected_revision {
                return Err(StoreError::RevisionConflict {
                    expected: expected_revision,
                    actual: current.revision,
                });
            }
            let source = history
                .iter()
                .find(|saved| saved.revision == saved_revision)
                .ok_or(StoreError::InvalidDocument(
                    "requested revision is unavailable",
                ))?;
            let mut restored = source.note()?.into_owned();
            if current.note()?.deleted || restored.deleted {
                return Err(StoreError::InvalidDocument("cannot restore a deleted note"));
            }
            restored.updated_at = restored_at;
            append_revision(index, object, checked, restored, expected_revision)
        })
    }

    fn with_index<R>(
        &self,
        effect: impl FnOnce(
            &mut ProfileNotesIndex<'_>,
            &mut dyn NotesObjectIo,
            &mut Option<ObjectDigest>,
        ) -> Result<R, StoreError>,
    ) -> Result<R, StoreError> {
        let mut checked = self
            .gate
            .lock()
            .map_err(|_| StoreError::Io("profile Notes store lock poisoned".to_owned()))?;
        self.provider.with_notes_object(|object| {
            let bytes = object.read()?;
            let mut index = ProfileNotesIndex::decode_checked(&bytes, &mut checked)?;
            effect(&mut index, object, &mut checked)
        })
    }
}

impl<P: NotesObjectAccess> NoteStore for ProfileNotesObjectStore<P> {
    fn list(&self, include_deleted: bool) -> Result<Vec<NoteSummary>, StoreError> {
        self.with_index(|index, _, _| {
            let mut notes = Vec::with_capacity(index.histories.len());
            for saved in index
                .histories
                .values()
                .filter_map(|history| history.last())
            {
                let note = saved.note()?;
                if include_deleted || !note.deleted {
                    notes.push(summary(&note));
                }
            }
            notes.sort_by(|left, right| {
                right
                    .updated_at
                    .cmp(&left.updated_at)
                    .then_with(|| left.id.0.cmp(&right.id.0))
            });
            Ok(notes)
        })
    }

    fn load(&self, id: ObjectId) -> Result<Option<NoteDocument>, StoreError> {
        self.with_index(|index, _, _| {
            let latest = index
                .histories
                .get(&id.0)
                .and_then(|history| history.last());
            latest
                .map(|saved| Ok(saved.note()?.into_owned()))
                .transpose()
        })
    }

    fn load_revision(
        &self,
        id: ObjectId,
        revision: u64,
    ) -> Result<Option<NoteDocument>, StoreError> {
        self.with_index(|index, _, _| {
            let wanted = index
                .histories
                .get(&id.0)
                .and_then(|history| history.iter().find(|saved| saved.revision == revision));
            wanted
                .map(|saved| Ok(saved.note()?.into_owned()))
                .transpose()
        })
    }

    fn commit(
        &self,
        note: &NoteDocument,
        expected_revision: u64,
    ) -> Result<NoteDocument, StoreError> {
        validate_candidate(note, expected_revision)?;
        self.with_index(|index, object, checked| {
            let history = index.histories.entry(note.id.0).or_default();
            let actual = history.last().map_or(0, |current| current.revision);
            if actual != expected_revision {
                if actual == expected_revision.saturating_add(1) {
                    if let Some(current) = history.last() {
                        let current = current.note()?;
                        if same_candidate(&current, note) {
                            object.confirm_directory_sync()?;
                            return Ok(current.into_owned());
                        }
                    }
                }
                return Err(StoreError::RevisionConflict {
                    expected: expected_revision,
                    actual,
                });
            }
            append_revision(index, object, checked, note.clone(), expected_revision)
        })
    }
}

fn append_revision(
    index: &mut ProfileNotesIndex<'_>,
    object: &mut dyn NotesObjectIo,
    checked: &mut Option<ObjectDigest>,
    mut saved: NoteDocument,
    expected_revision: u64,
) -> Result<NoteDocument, StoreError> {
    let revision = expected_revision
        .checked_add(1)
        .ok_or(StoreError::RevisionOverflow)?;
    saved.revision = revision;
    let encoded = super::encode_note_record(&saved)?;
    index
        .histories
        .entry(saved.id.0)
        .or_default()
        .push(SavedRevision {
            revision,
            note: None,
            payload: Cow::Owned(encoded),
        });
    let bytes = index.encode()?;
    object.write(&bytes)?;
    // Every record in it was checked, the new one just above.
    *checked = Some(object_digest(&bytes));
    Ok(saved)
}

pub fn empty_profile_notes_object() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(INDEX_MAGIC.len() + 4);
    bytes.extend_from_slice(INDEX_MAGIC);
    bytes.extend_from_slice(&0_u32.to_be_bytes());
    bytes
}

/// One saved revision and the canonical text it is stored as. The text was
/// checked, so a write can keep it as it is.
struct SavedRevision<'a> {
    revision: u64,
    /// The decoded text, where the check has just produced it.
    note: Option<NoteDocument>,
    payload: Cow<'a, str>,
}

impl SavedRevision<'_> {
    fn note(&self) -> Result<Cow<'_, NoteDocument>, StoreError> {
        match &self.note {
            Some(note) => Ok(Cow::Borrowed(note)),
            None => decode_stored(&self.payload, &HostObjectIdSource::new())
                .map(Cow::Owned)
                .map_err(|error| StoreError::Corrupt(error.to_string())),
        }
    }
}

/// Decodes one stored note and refuses it unless it is `revision` of `id` in
/// its canonical form.
fn checked_note(id: u64, revision: u64, stored: &str) -> Result<NoteDocument, StoreError> {
    let note = decode_stored(stored, &HostObjectIdSource::new())
        .map_err(|error| StoreError::Corrupt(error.to_string()))?;
    if note.id.0 != id || note.revision != revision {
        return Err(StoreError::Corrupt(
            "profile Notes object key disagrees with document".to_owned(),
        ));
    }
    validate_candidate(&note, revision).map_err(|error| StoreError::Corrupt(error.to_string()))?;
    // The canonical text of a note is what it is stored as, and that was
    // decoded to this note just now. Only a different text needs the
    // checked encoder, to tell why it is refused.
    if encode_stored(&note) != stored {
        encode_stored_checked(&note).map_err(StoreError::InvalidDocument)?;
        return Err(StoreError::Corrupt(
            "profile Notes document is not canonical".to_owned(),
        ));
    }
    Ok(note)
}

struct ProfileNotesIndex<'a> {
    histories: BTreeMap<u64, Vec<SavedRevision<'a>>>,
}

impl<'a> ProfileNotesIndex<'a> {
    /// Reads the object and checks each saved revision in it, unless `checked`
    /// says that exactly these bytes have already passed.
    fn decode_checked(
        bytes: &'a [u8],
        checked: &mut Option<ObjectDigest>,
    ) -> Result<Self, StoreError> {
        let digest = object_digest(bytes);
        let index = Self::decode(bytes, *checked == Some(digest))?;
        *checked = Some(digest);
        Ok(index)
    }

    fn decode(bytes: &'a [u8], unchanged: bool) -> Result<Self, StoreError> {
        if bytes.len() > MAX_INDEX_BYTES || !bytes.starts_with(INDEX_MAGIC) {
            return Err(StoreError::Corrupt(
                "invalid profile Notes object header".to_owned(),
            ));
        }
        let mut cursor = INDEX_MAGIC.len();
        let record_count = read_u32(bytes, &mut cursor)? as usize;
        if record_count > MAX_INDEX_RECORDS {
            return Err(StoreError::Corrupt(
                "profile Notes object has too many revisions".to_owned(),
            ));
        }

        let mut histories = BTreeMap::<u64, Vec<SavedRevision<'a>>>::new();
        let mut previous = None;
        for _ in 0..record_count {
            let id = read_u64(bytes, &mut cursor)?;
            let revision = read_u64(bytes, &mut cursor)?;
            let payload_len = read_u32(bytes, &mut cursor)? as usize;
            if revision == 0 || payload_len > super::MAX_STORED_NOTE_BYTES {
                return Err(StoreError::Corrupt(
                    "invalid profile Notes revision record".to_owned(),
                ));
            }
            let key = (id, revision);
            if previous.is_some_and(|prior| prior >= key) {
                return Err(StoreError::Corrupt(
                    "profile Notes revisions are not canonical".to_owned(),
                ));
            }
            previous = Some(key);
            let payload = take(bytes, &mut cursor, payload_len)?;
            let stored = std::str::from_utf8(payload)
                .map_err(|error| StoreError::Corrupt(error.to_string()))?;
            let note = if unchanged {
                None
            } else {
                Some(checked_note(id, revision, stored)?)
            };
            let history = histories.entry(id).or_default();
            let expected_revision = history
                .last()
                .and_then(|current| current.revision.checked_add(1))
                .unwrap_or(1);
            if revision != expected_revision {
                return Err(StoreError::Corrupt(
                    "profile Notes revision history has a gap".to_owned(),
                ));
            }
            history.push(SavedRevision {
                revision,
                note,
                payload: Cow::Borrowed(stored),
            });
        }
        if cursor != bytes.len() {
            return Err(StoreError::Corrupt(
                "profile Notes object has trailing bytes".to_owned(),
            ));
        }
        Ok(Self { histories })
    }

    fn encode(&self) -> Result<Vec<u8>, StoreError> {
        let record_count = self
            .histories
            .values()
            .try_fold(0_usize, |count, history| count.checked_add(history.len()))
            .ok_or_else(|| {
                StoreError::Corrupt("profile Notes revision count overflow".to_owned())
            })?;
        if record_count > MAX_INDEX_RECORDS {
            return Err(StoreError::Unavailable);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve(INDEX_MAGIC.len() + 4)
            .map_err(|_| StoreError::Unavailable)?;
        bytes.extend_from_slice(INDEX_MAGIC);
        bytes.extend_from_slice(&(record_count as u32).to_be_bytes());
        for (id, history) in &self.histories {
            let mut expected_revision = 1_u64;
            for SavedRevision {
                revision, payload, ..
            } in history
            {
                if *revision != expected_revision {
                    return Err(StoreError::Corrupt(
                        "profile Notes history is not contiguous".to_owned(),
                    ));
                }
                if payload.len() > super::MAX_STORED_NOTE_BYTES {
                    return Err(StoreError::InvalidDocument("note exceeds 16 MiB"));
                }
                let payload_len = u32::try_from(payload.len())
                    .map_err(|_| StoreError::InvalidDocument("note exceeds 16 MiB"))?;
                let additional = 20_usize
                    .checked_add(payload.len())
                    .ok_or(StoreError::Unavailable)?;
                let total = bytes
                    .len()
                    .checked_add(additional)
                    .ok_or(StoreError::Unavailable)?;
                if total > MAX_INDEX_BYTES {
                    return Err(StoreError::Unavailable);
                }
                bytes
                    .try_reserve(additional)
                    .map_err(|_| StoreError::Unavailable)?;
                bytes.extend_from_slice(&id.to_be_bytes());
                bytes.extend_from_slice(&revision.to_be_bytes());
                bytes.extend_from_slice(&payload_len.to_be_bytes());
                bytes.extend_from_slice(payload.as_bytes());
                expected_revision = expected_revision
                    .checked_add(1)
                    .ok_or(StoreError::RevisionOverflow)?;
            }
        }
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(StoreError::Unavailable);
        }
        Ok(bytes)
    }
}

fn take<'a>(bytes: &'a [u8], cursor: &mut usize, length: usize) -> Result<&'a [u8], StoreError> {
    let end = cursor
        .checked_add(length)
        .ok_or_else(|| StoreError::Corrupt("profile Notes length overflow".to_owned()))?;
    let value = bytes
        .get(*cursor..end)
        .ok_or_else(|| StoreError::Corrupt("truncated profile Notes object".to_owned()))?;
    *cursor = end;
    Ok(value)
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, StoreError> {
    let bytes = take(bytes, cursor, 4)?;
    Ok(u32::from_be_bytes(
        bytes.try_into().expect("checked length"),
    ))
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, StoreError> {
    let bytes = take(bytes, cursor, 8)?;
    Ok(u64::from_be_bytes(
        bytes.try_into().expect("checked length"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Block, BlockKind};
    use crate::markdown::STORED_DECODES;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct State {
        bytes: Option<Vec<u8>>,
        writes: usize,
        syncs: usize,
        replay_sync_unknown: bool,
        write_outcome_unknown: bool,
        allow_initial_index: bool,
    }

    #[derive(Clone)]
    struct FakeAccess {
        state: Arc<Mutex<State>>,
        live: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }

    impl FakeAccess {
        fn new(allow_initial_index: bool) -> Self {
            let state = State {
                allow_initial_index,
                ..State::default()
            };
            Self {
                state: Arc::new(Mutex::new(state)),
                live: Arc::new(AtomicBool::new(true)),
                calls: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn revoke(&self) {
            self.live.store(false, Ordering::Release);
        }

        fn counts(&self) -> (usize, usize, usize) {
            let state = self.state.lock().unwrap();
            (
                self.calls.load(Ordering::Acquire),
                state.writes,
                state.syncs,
            )
        }
    }

    struct FakeIo<'a>(&'a mut State);

    impl NotesObjectIo for FakeIo<'_> {
        fn read(&mut self) -> Result<Vec<u8>, StoreError> {
            self.0.bytes.clone().ok_or(StoreError::Unavailable)
        }

        fn write(&mut self, bytes: &[u8]) -> Result<(), StoreError> {
            self.0.bytes = Some(bytes.to_vec());
            self.0.writes += 1;
            if self.0.write_outcome_unknown {
                return Err(StoreError::OutcomeUnknown);
            }
            Ok(())
        }

        fn confirm_directory_sync(&mut self) -> Result<(), StoreError> {
            self.0.syncs += 1;
            if self.0.replay_sync_unknown {
                return Err(StoreError::OutcomeUnknown);
            }
            Ok(())
        }

        fn initialize(
            &mut self,
            empty_index: &[u8],
            validate: &mut dyn FnMut(&[u8]) -> Result<(), StoreError>,
        ) -> Result<(), StoreError> {
            match self.0.bytes.as_deref() {
                Some(bytes) => validate(bytes),
                None if self.0.allow_initial_index => {
                    validate(empty_index)?;
                    self.write(empty_index)
                }
                None => Err(StoreError::Unavailable),
            }
        }
    }

    impl NotesObjectAccess for FakeAccess {
        fn with_notes_object<R>(
            &self,
            operation: impl FnOnce(&mut dyn NotesObjectIo) -> Result<R, StoreError>,
        ) -> Result<R, StoreError> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            if !self.live.load(Ordering::Acquire) {
                return Err(StoreError::SessionGateRejected);
            }
            let mut state = self.state.lock().map_err(|_| StoreError::Unavailable)?;
            operation(&mut FakeIo(&mut state))
        }
    }

    fn note() -> NoteDocument {
        let mut note = NoteDocument::new(
            ObjectId(0x1234),
            "owner-backed note".to_owned(),
            Timestamp(7),
        );
        note.blocks.push(Block::new(
            ObjectId(0x1235),
            BlockKind::Paragraph("stored through the owner".to_owned()),
        ));
        note
    }

    #[test]
    fn profile_store_initializes_reads_and_commits_inside_one_owner_callback_each() {
        let access = FakeAccess::new(true);
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let input = note();
        let saved = store.commit(&input, 0).unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(store.load(saved.id).unwrap(), Some(saved.clone()));
        assert_eq!(
            store.load_revision(saved.id, 1).unwrap(),
            Some(saved.clone())
        );
        assert_eq!(store.list(false).unwrap().len(), 1);
        assert_eq!(access.counts().0, 5);
    }

    #[test]
    fn profile_store_restores_one_revision_and_preserves_the_recovery_point() {
        let access = FakeAccess::new(true);
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let first = store.commit(&note(), 0).unwrap();
        let mut next = first.clone();
        next.title = "previous current revision".to_owned();
        let current = store.commit(&next, first.revision).unwrap();

        let (calls, writes, _) = access.counts();
        assert_eq!(
            store.restore_saved_revision(first.id, first.revision, first.revision, Timestamp(9)),
            Err(StoreError::RevisionConflict {
                expected: first.revision,
                actual: current.revision,
            })
        );
        assert_eq!(access.counts().1, writes);

        let restored = store
            .restore_saved_revision(first.id, first.revision, current.revision, Timestamp(9))
            .unwrap();
        assert_eq!(access.counts().0, calls + 2);
        assert_eq!(access.counts().1, writes + 1);
        assert_eq!(restored.revision, current.revision + 1);
        assert_eq!(restored.updated_at, Timestamp(9));
        assert_eq!(restored.blocks, first.blocks);
        assert_eq!(restored.title, first.title);

        let reopened = ProfileNotesObjectStore::new(access.clone());
        assert_eq!(reopened.load(first.id).unwrap(), Some(restored));
        assert_eq!(
            reopened.load_revision(first.id, current.revision).unwrap(),
            Some(current)
        );
        access.revoke();
        assert_eq!(
            reopened.restore_saved_revision(first.id, first.revision, 3, Timestamp(10)),
            Err(StoreError::SessionGateRejected)
        );
        assert_eq!(access.counts().1, writes + 1);
    }

    #[test]
    fn restore_refuses_an_unavailable_source_without_writing() {
        let access = FakeAccess::new(true);
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let original = store.commit(&note(), 0).unwrap();
        let mut deleted = original.clone();
        deleted.deleted = true;
        let deleted = store.commit(&deleted, original.revision).unwrap();

        let writes = access.counts().1;
        assert_eq!(
            store.restore_saved_revision(
                original.id,
                original.revision,
                deleted.revision,
                Timestamp(9)
            ),
            Err(StoreError::InvalidDocument("cannot restore a deleted note"))
        );
        assert_eq!(
            store.restore_saved_revision(original.id, 99, deleted.revision, Timestamp(9)),
            Err(StoreError::InvalidDocument(
                "requested revision is unavailable"
            ))
        );
        assert_eq!(access.counts().1, writes);
        assert_eq!(store.load(original.id).unwrap(), Some(deleted));
    }

    #[test]
    fn restore_returns_unknown_when_the_provider_cannot_confirm_the_write() {
        let access = FakeAccess::new(true);
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let first = store.commit(&note(), 0).unwrap();
        let mut next = first.clone();
        next.title = "current note".to_owned();
        let current = store.commit(&next, first.revision).unwrap();

        let writes = access.counts().1;
        access.state.lock().unwrap().write_outcome_unknown = true;
        assert_eq!(
            store.restore_saved_revision(first.id, first.revision, current.revision, Timestamp(9)),
            Err(StoreError::OutcomeUnknown)
        );
        assert_eq!(access.counts().1, writes + 1);
        let reopened = ProfileNotesObjectStore::new(access);
        assert_eq!(
            reopened.load_revision(first.id, current.revision).unwrap(),
            Some(current)
        );
    }

    #[test]
    fn profile_store_rejects_unreadable_updates_before_write_and_preserves_saved_revision() {
        let access = FakeAccess::new(true);
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let saved = store.commit(&note(), 0).unwrap();
        let saved_bytes = access.state.lock().unwrap().bytes.clone().unwrap();
        let writes_before = access.counts().1;

        let mut empty_after_body = saved.clone();
        empty_after_body.blocks = vec![
            Block::new(
                ObjectId(0x1235),
                BlockKind::Paragraph("body paragraph".to_owned()),
            ),
            Block::new(ObjectId(0x1236), BlockKind::Paragraph(String::new())),
        ];
        let mut marker_after_blank_line = saved.clone();
        marker_after_blank_line.blocks = vec![Block::new(
            ObjectId(0x1235),
            BlockKind::Paragraph(
                "body paragraph\n\n<!--nagi:block-id=000000000000beef-->\n".to_owned(),
            ),
        )];
        let mut crlf_marker_after_blank_line = saved.clone();
        crlf_marker_after_blank_line.blocks = vec![Block::new(
            ObjectId(0x1235),
            BlockKind::Paragraph(
                "body paragraph\r\n\r\n<!--nagi:block-id=000000000000beef-->\r\n".to_owned(),
            ),
        )];

        for (case, candidate) in [
            ("empty paragraph after body", &empty_after_body),
            (
                "marker-like body after blank line",
                &marker_after_blank_line,
            ),
            (
                "CRLF marker-like body after blank line",
                &crlf_marker_after_blank_line,
            ),
        ] {
            assert_eq!(
                store.commit(candidate, saved.revision),
                Err(StoreError::InvalidDocument(
                    "stored Markdown cannot reproduce this Notes document"
                )),
                "{case} must be a clear rejection, not a successful or unknown write"
            );
            assert_eq!(
                access.state.lock().unwrap().bytes.as_deref(),
                Some(saved_bytes.as_slice()),
                "{case} must preserve the existing profile object"
            );
            assert_eq!(access.counts().1, writes_before, "{case} must not write");
            assert_eq!(
                store.load_revision(saved.id, saved.revision),
                Ok(Some(saved.clone())),
                "{case} must leave the prior revision readable"
            );
        }

        let mut readable_update = saved.clone();
        readable_update.blocks = vec![Block::new(
            ObjectId(0x1235),
            BlockKind::Paragraph("a normal readable update".to_owned()),
        )];
        let mut expected = readable_update.clone();
        expected.revision = saved.revision + 1;
        assert_eq!(
            store.commit(&readable_update, saved.revision),
            Ok(expected.clone())
        );
        assert_eq!(store.load(saved.id), Ok(Some(expected.clone())));
        let reopened = ProfileNotesObjectStore::new(access);
        assert_eq!(
            reopened.load_revision(saved.id, expected.revision),
            Ok(Some(expected))
        );
    }

    #[test]
    fn profile_store_returns_a_new_durable_write_but_requires_confirmation_for_replay() {
        let access = FakeAccess::new(true);
        access.state.lock().unwrap().replay_sync_unknown = true;
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let input = note();

        let saved = store.commit(&input, 0).unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(access.counts(), (2, 2, 0));

        assert_eq!(store.commit(&input, 0), Err(StoreError::OutcomeUnknown));
        assert_eq!(access.counts(), (3, 2, 1));
        assert_eq!(store.load(saved.id).unwrap(), Some(saved));
    }

    #[test]
    fn profile_store_denies_each_operation_after_owner_session_revoke() {
        let access = FakeAccess::new(true);
        let store = ProfileNotesObjectStore::new(access.clone());
        store.ensure_initialized().unwrap();
        let saved = store.commit(&note(), 0).unwrap();
        access.revoke();

        assert_eq!(store.list(false), Err(StoreError::SessionGateRejected));
        assert_eq!(store.load(saved.id), Err(StoreError::SessionGateRejected));
        assert_eq!(
            store.load_revision(saved.id, saved.revision),
            Err(StoreError::SessionGateRejected)
        );
        assert_eq!(
            store.commit(&saved, saved.revision),
            Err(StoreError::SessionGateRejected)
        );
        let (callbacks, writes, _) = access.counts();
        assert_eq!(callbacks, 6);
        assert_eq!(writes, 2);
    }

    #[test]
    fn home_title_search_keeps_profile_objects_separate_after_owner_revoke() {
        use crate::search::{HomeNoteTitle, NotesSearchProvider};

        let owner_a = FakeAccess::new(true);
        let owner_b = FakeAccess::new(true);
        let store_a = Arc::new(ProfileNotesObjectStore::new(owner_a.clone()));
        let store_b = Arc::new(ProfileNotesObjectStore::new(owner_b));
        let mut doc_a = note();
        doc_a.title = "crosscheck-note".into();
        let mut doc_b = doc_a.clone();
        doc_b.title = "secondproof-note".into();
        store_a.ensure_initialized().unwrap();
        store_b.ensure_initialized().unwrap();
        store_a.commit(&doc_a, 0).unwrap();
        store_b.commit(&doc_b, 0).unwrap();

        let provider_a = NotesSearchProvider::new(store_a);
        let provider_b = NotesSearchProvider::new(store_b);
        let row_a = HomeNoteTitle {
            object_id: doc_a.id,
            title: doc_a.title,
        };
        let row_b = HomeNoteTitle {
            object_id: doc_b.id,
            title: doc_b.title,
        };
        assert_eq!(
            provider_a.search_titles_for_home("crosscheck", 10, || Ok(())),
            Ok(vec![row_a])
        );
        assert_eq!(
            provider_a.search_titles_for_home("secondproof", 10, || Ok(())),
            Ok(vec![])
        );
        assert_eq!(
            provider_b.search_titles_for_home("crosscheck", 10, || Ok(())),
            Ok(vec![])
        );
        assert_eq!(
            provider_b.search_titles_for_home("secondproof", 10, || Ok(())),
            Ok(vec![row_b.clone()])
        );

        owner_a.revoke();
        assert_eq!(
            provider_a.search_titles_for_home("crosscheck", 10, || Ok(())),
            Err(StoreError::SessionGateRejected)
        );
        assert_eq!(
            provider_b.search_titles_for_home("secondproof", 10, || Ok(())),
            Ok(vec![row_b])
        );
    }

    #[test]
    fn profile_store_does_not_initialize_an_unreserved_or_corrupt_object() {
        let unreserved = FakeAccess::new(false);
        let store = ProfileNotesObjectStore::new(unreserved.clone());
        assert_eq!(store.ensure_initialized(), Err(StoreError::Unavailable));
        assert_eq!(unreserved.counts().1, 0);

        let corrupt = FakeAccess::new(true);
        corrupt.state.lock().unwrap().bytes = Some(b"unknown object contents".to_vec());
        let store = ProfileNotesObjectStore::new(corrupt.clone());
        assert!(matches!(
            store.ensure_initialized(),
            Err(StoreError::Corrupt(_))
        ));
        assert_eq!(
            corrupt.state.lock().unwrap().bytes.as_deref(),
            Some(b"unknown object contents".as_slice())
        );
        assert_eq!(corrupt.counts().1, 0);
    }

    /// The stored form of `notes`, written one record at a time with the
    /// checked encoder, independently of `ProfileNotesIndex`.
    fn object_of<'a>(notes: impl IntoIterator<Item = &'a NoteDocument>) -> Vec<u8> {
        let payloads = notes.into_iter().map(|note| {
            let payload = encode_stored_checked(note).unwrap();
            (note.id.0, note.revision, payload)
        });
        object_of_payloads(&payloads.collect::<Vec<_>>())
    }

    fn object_of_payloads(records: &[(u64, u64, String)]) -> Vec<u8> {
        let mut bytes = INDEX_MAGIC.to_vec();
        bytes.extend_from_slice(&(records.len() as u32).to_be_bytes());
        for (id, revision, payload) in records {
            bytes.extend_from_slice(&id.to_be_bytes());
            bytes.extend_from_slice(&revision.to_be_bytes());
            bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            bytes.extend_from_slice(payload.as_bytes());
        }
        bytes
    }

    /// Three revisions each of `count` notes, in the order they are stored.
    fn histories(count: u64) -> Vec<NoteDocument> {
        let mut notes = Vec::new();
        for id in 1..=count {
            for revision in 1..=3 {
                let mut saved = note();
                saved.id = ObjectId(id);
                saved.revision = revision;
                saved.title = format!("\u{30e1}\u{30e2} {id}.{revision}");
                saved.deleted = id == 2 && revision == 3;
                notes.push(saved);
            }
        }
        notes
    }

    fn store_with(bytes: Vec<u8>) -> (FakeAccess, ProfileNotesObjectStore<FakeAccess>) {
        let access = FakeAccess::new(false);
        access.state.lock().unwrap().bytes = Some(bytes);
        (access.clone(), ProfileNotesObjectStore::new(access))
    }

    fn decodes(operation: impl FnOnce()) -> usize {
        let before = STORED_DECODES.get();
        operation();
        STORED_DECODES.get() - before
    }

    /// Opening Notes and every save after it take several operations. Only the
    /// first one may cost more for each revision that was ever saved.
    #[test]
    fn unchanged_revisions_are_decoded_only_by_the_first_operation() {
        let mut commits = Vec::new();
        for count in [2, 20] {
            let saved = histories(count);
            let (_, store) = store_with(object_of(&saved));
            let open = decodes(|| store.ensure_initialized().unwrap());
            assert_eq!(open, saved.len());
            let list = || assert_eq!(store.list(true).unwrap().len(), count as usize);
            assert_eq!(decodes(list), count as usize);
            let read = || {
                let read = store.load_revision(ObjectId(1), 2).unwrap();
                assert_eq!(read.as_ref(), Some(&saved[1]));
                assert_eq!(store.load(ObjectId(1)).unwrap().as_ref(), Some(&saved[2]));
                assert_eq!(store.load_revision(ObjectId(1), 9), Ok(None));
            };
            assert_eq!(decodes(read), 2);
            let mut next = saved[2].clone();
            next.title.push('!');
            commits.push(decodes(|| drop(store.commit(&next, 3).unwrap())));
            assert_eq!(decodes(list), count as usize, "after a save");
        }
        // A save checks only the revision that it adds.
        assert_eq!(commits[0], commits[1]);
        assert!(commits[0] <= 2, "{commits:?}");
    }

    /// A store that has checked the object must notice any later change to it.
    #[test]
    fn an_object_changed_after_it_was_checked_is_checked_again() {
        let saved = histories(1);
        let whole = object_of(&saved);
        let (access, store) = store_with(whole.clone());
        let put = |bytes: &[u8]| access.state.lock().unwrap().bytes = Some(bytes.to_vec());
        for offset in 0..whole.len() {
            put(&whole);
            assert_eq!(store.load(ObjectId(1)).unwrap().as_ref(), Some(&saved[2]));
            let mut damaged = whole.clone();
            damaged[offset] ^= 1;
            put(&damaged);
            assert!(store.load(ObjectId(1)).is_err(), "offset {offset}");
            assert!(store.list(true).is_err(), "offset {offset}");
            assert!(store.commit(&note(), 0).is_err(), "offset {offset}");
        }
        assert_eq!(access.counts().1, 0);
        // Another valid object is read as what it is, not as the one before.
        put(&object_of(&saved[..1]));
        assert_eq!(store.load(ObjectId(1)).unwrap().as_ref(), Some(&saved[0]));
    }

    #[test]
    fn a_save_adds_one_record_and_keeps_every_other_byte() {
        let saved = histories(3);
        for (id, revision) in [(1, 3), (2, 3), (3, 3), (9, 0)] {
            let (access, store) = store_with(object_of(&saved));
            let mut next = note();
            next.id = ObjectId(id);
            next.revision = revision;
            next.title = "changed".to_owned();
            let added = store.commit(&next, revision).unwrap();
            let mut expected = saved.clone();
            expected.push(added);
            expected.sort_by_key(|note| (note.id.0, note.revision));
            assert_eq!(
                access.state.lock().unwrap().bytes.as_deref(),
                Some(object_of(&expected).as_slice()),
                "note {id}"
            );
        }
    }

    #[test]
    fn every_damaged_byte_is_still_refused_and_never_replaced() {
        let whole = object_of(&histories(1));
        for offset in 0..whole.len() {
            let mut damaged = whole.clone();
            damaged[offset] ^= 1;
            let (access, store) = store_with(damaged.clone());
            assert!(store.ensure_initialized().is_err(), "offset {offset}");
            assert!(store.list(true).is_err(), "offset {offset}");
            assert!(store.commit(&note(), 0).is_err(), "offset {offset}");
            let state = access.state.lock().unwrap();
            assert_eq!(state.bytes.as_deref(), Some(damaged.as_slice()));
            assert_eq!(state.writes, 0, "offset {offset}");
        }
    }

    /// The decoder also reads the first version and other spacing. Nothing is
    /// damaged in these records, but this object keeps only one form.
    #[test]
    fn a_readable_record_in_another_form_is_still_refused() {
        let mut saved = note();
        saved.revision = 1;
        let canonical = encode_stored_checked(&saved).unwrap();
        let (before, rest) = canonical.split_once("document-sha256: ").unwrap();
        let body = rest.split_once("\n---\n").unwrap().1;
        let before = before.replace("deleted: false", "deleted:  false");
        let digest = <sha2::Sha256 as sha2::Digest>::digest(format!("{before}---\n{body}"));
        let digest: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let other_spacing = format!("{before}document-sha256: {digest}\n---\n{body}");
        let version_1 = crate::markdown::encode_stored_v1(&saved);

        for payload in [other_spacing, version_1] {
            assert_eq!(
                decode_stored(&payload, &HostObjectIdSource::new()).as_ref(),
                Ok(&saved)
            );
            let bytes = object_of_payloads(&[(saved.id.0, 1, payload)]);
            let (access, store) = store_with(bytes.clone());
            assert!(matches!(store.list(true), Err(StoreError::Corrupt(_))));
            assert!(store.commit(&saved, 1).is_err());
            let state = access.state.lock().unwrap();
            assert_eq!(state.bytes.as_deref(), Some(bytes.as_slice()));
            assert_eq!(state.writes, 0);
        }
    }
}
