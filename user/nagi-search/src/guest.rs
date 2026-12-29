use alloc::vec::Vec;

use crate::{BackendError, SnapshotBackend};

pub const GUEST_FILE_BYTES: usize = 1024;
const MANIFEST_BYTES: usize = 36;
const MANIFEST_VERSION: u16 = 1;
const MAX_GUEST_CHUNKS: usize = 4;
pub const MAX_GUEST_SNAPSHOT_BYTES: usize = GUEST_FILE_BYTES * MAX_GUEST_CHUNKS;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SnapshotSlot {
    A,
    B,
}

impl SnapshotSlot {
    const fn index(self) -> u8 {
        match self {
            Self::A => 0,
            Self::B => 1,
        }
    }

    const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum SnapshotFile {
    Manifest,
    Chunk(u8),
}

/// File operations supplied by the target VFS adapter. A read returns `None`
/// only for a missing file; I/O errors must remain distinguishable from
/// missing or corrupt snapshot data.
pub trait SnapshotFileStore {
    fn read_file(
        &mut self,
        slot: SnapshotSlot,
        file: SnapshotFile,
        buffer: &mut [u8; GUEST_FILE_BYTES],
    ) -> Result<Option<usize>, BackendError>;
    fn write_file(
        &mut self,
        slot: SnapshotSlot,
        file: SnapshotFile,
        bytes: &[u8],
    ) -> Result<(), BackendError>;
    fn remove_file(&mut self, slot: SnapshotSlot, file: SnapshotFile) -> Result<(), BackendError>;
    fn flush(&mut self) -> Result<(), BackendError>;
}

struct SlotSnapshot {
    generation: u64,
    bytes: Vec<u8>,
}

/// A crash-recoverable bounded snapshot backend for the current Nagi VFS.
///
/// It keeps two generations in separate file slots. Chunk files are written
/// and flushed before the slot manifest is replaced; the manifest is the
/// commit record. If the newest slot is incomplete or corrupt, loading falls
/// back to the older verified slot. The current VFS stores one 1 KiB block
/// per file and has a small inode table, so this adapter deliberately caps a
/// snapshot at 4 KiB even though the general search contract permits larger
/// host snapshots.
///
/// An uncertain manifest commit blocks this instance's writes. Its next load
/// first retries the flush fence, then validates both slots. Normal loads are
/// read-only; a recovery load may flush pending writes. The latch is local to
/// this instance, not writer coordination or a durable recovery record.
pub struct GuestSnapshotBackend<F: SnapshotFileStore> {
    files: F,
    recovery_required: bool,
}

impl<F: SnapshotFileStore> GuestSnapshotBackend<F> {
    pub const fn new(files: F) -> Self {
        Self {
            files,
            recovery_required: false,
        }
    }

    /// Reopen a store after a prior instance may have left a visible but
    /// unsynced manifest. The caller must hold exclusive ownership from this
    /// fence through slot selection and any subsequent commit.
    pub fn reopen_fenced(mut files: F) -> Result<Self, BackendError> {
        files.flush().map_err(|_| BackendError::RecoveryRequired)?;
        Ok(Self::new(files))
    }

    /// Consume the backend, including its local recovery latch. The owner must
    /// preserve any unresolved recovery requirement when reusing the store.
    pub fn into_file_store(self) -> F {
        self.files
    }

    fn inspect_slot(
        &mut self,
        slot: SnapshotSlot,
    ) -> Result<(bool, Option<SlotSnapshot>), BackendError> {
        let Some(manifest) = self.read_file(slot, SnapshotFile::Manifest)? else {
            return Ok((false, None));
        };
        let Ok((generation, length, chunk_count, expected_digest)) =
            decode_slot_manifest(slot.index(), &manifest)
        else {
            return Ok((true, None));
        };
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| BackendError::Capacity)?;
        for index in 0..chunk_count {
            let Some(chunk) = self.read_file(slot, SnapshotFile::Chunk(index as u8))? else {
                return Ok((true, None));
            };
            let expected_length = (length - bytes.len()).min(GUEST_FILE_BYTES);
            if chunk.len() != expected_length {
                return Ok((true, None));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() != length || checksum(&bytes) != expected_digest {
            return Ok((true, None));
        }
        Ok((true, Some(SlotSnapshot { generation, bytes })))
    }

    fn read_file(
        &mut self,
        slot: SnapshotSlot,
        file: SnapshotFile,
    ) -> Result<Option<Vec<u8>>, BackendError> {
        let mut buffer = [0; GUEST_FILE_BYTES];
        let Some(length) = self.files.read_file(slot, file, &mut buffer)? else {
            return Ok(None);
        };
        if length > GUEST_FILE_BYTES {
            return Err(BackendError::Io);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| BackendError::Capacity)?;
        bytes.extend_from_slice(&buffer[..length]);
        Ok(Some(bytes))
    }

    fn write_file(
        &mut self,
        slot: SnapshotSlot,
        file: SnapshotFile,
        bytes: &[u8],
    ) -> Result<(), BackendError> {
        if bytes.len() > GUEST_FILE_BYTES {
            return Err(BackendError::SnapshotTooLarge);
        }
        self.files.write_file(slot, file, bytes)
    }

    fn remove_file_if_present(
        &mut self,
        slot: SnapshotSlot,
        file: SnapshotFile,
    ) -> Result<(), BackendError> {
        self.files.remove_file(slot, file)
    }

    /// Load the validated committed snapshot together with its manifest generation.
    /// The generation identifies these exact bytes. A corrupt newer slot cannot
    /// supply the generation for an older recovered snapshot.
    pub fn load_committed_snapshot(&mut self) -> Result<Option<(u64, Vec<u8>)>, BackendError> {
        if self.recovery_required {
            // Settle a previously uncertain commit before trusting cached reads.
            // A failed fence or load keeps this instance write-blocked.
            self.files
                .flush()
                .map_err(|_| BackendError::RecoveryRequired)?;
        }
        let (a_present, a) = self.inspect_slot(SnapshotSlot::A)?;
        let (b_present, b) = self.inspect_slot(SnapshotSlot::B)?;
        let selected = match (a, b) {
            (Some(a), Some(b)) if b.generation > a.generation => Some(b),
            (Some(a), Some(_)) => Some(a),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) if a_present || b_present => return Err(BackendError::Io),
            (None, None) => None,
        };
        self.recovery_required = false;
        Ok(selected.map(|snapshot| (snapshot.generation, snapshot.bytes)))
    }
}

impl<F: SnapshotFileStore> GuestSnapshotBackend<F> {
    /// Stage and sync the inactive slot, then publish its manifest via the
    /// caller's storage policy. The callback must commit the supplied manifest
    /// once and report errors if publication failed or is uncertain.
    pub fn write_snapshot_with_manifest(
        &mut self,
        snapshot: &[u8],
        publish: impl FnOnce(&mut F, SnapshotSlot, &[u8]) -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        if self.recovery_required {
            return Err(BackendError::RecoveryRequired);
        }
        if snapshot.len() > MAX_GUEST_SNAPSHOT_BYTES {
            return Err(BackendError::SnapshotTooLarge);
        }
        let (a_present, a) = self.inspect_slot(SnapshotSlot::A)?;
        let (b_present, b) = self.inspect_slot(SnapshotSlot::B)?;
        let (active_slot, generation) = match (a, b) {
            (Some(a), Some(b)) if b.generation > a.generation => (SnapshotSlot::B, b.generation),
            (Some(a), Some(b)) => (SnapshotSlot::A, a.generation.max(b.generation)),
            (Some(a), None) => (SnapshotSlot::A, a.generation),
            (None, Some(b)) => (SnapshotSlot::B, b.generation),
            (None, None) if a_present || b_present => return Err(BackendError::Io),
            (None, None) => (SnapshotSlot::B, 0),
        };
        let generation = generation.checked_add(1).ok_or(BackendError::Io)?;
        let target_slot = active_slot.other();
        let chunk_count = snapshot.len().div_ceil(GUEST_FILE_BYTES);

        for index in 0..MAX_GUEST_CHUNKS {
            let file = SnapshotFile::Chunk(index as u8);
            if index < chunk_count {
                let start = index * GUEST_FILE_BYTES;
                let end = (start + GUEST_FILE_BYTES).min(snapshot.len());
                self.write_file(target_slot, file, &snapshot[start..end])?;
            } else {
                self.remove_file_if_present(target_slot, file)?;
            }
        }
        self.files.flush()?;

        let manifest = encode_slot_manifest(target_slot.index(), generation, snapshot)?;
        // An error from the manifest write itself may follow a visible write.
        // Retain the latch on either error; only a fenced load can clear it.
        self.recovery_required = true;
        publish(&mut self.files, target_slot, &manifest)
            .map_err(|_| BackendError::RecoveryRequired)?;
        self.files
            .flush()
            .map_err(|_| BackendError::RecoveryRequired)?;
        self.recovery_required = false;
        Ok(())
    }
}

impl<F: SnapshotFileStore> SnapshotBackend for GuestSnapshotBackend<F> {
    fn load_snapshot(&mut self) -> Result<Option<Vec<u8>>, BackendError> {
        Ok(self.load_committed_snapshot()?.map(|(_, bytes)| bytes))
    }

    fn write_snapshot(&mut self, snapshot: &[u8]) -> Result<(), BackendError> {
        self.write_snapshot_with_manifest(snapshot, |store, slot, manifest| {
            store.write_file(slot, SnapshotFile::Manifest, manifest)
        })
    }
}

fn encode_slot_manifest(
    slot: u8,
    generation: u64,
    snapshot: &[u8],
) -> Result<[u8; MANIFEST_BYTES], BackendError> {
    if slot > 1 || snapshot.len() > MAX_GUEST_SNAPSHOT_BYTES {
        return Err(BackendError::SnapshotTooLarge);
    }
    let chunk_count = snapshot.len().div_ceil(GUEST_FILE_BYTES);
    let mut bytes = [0; MANIFEST_BYTES];
    bytes[..4].copy_from_slice(b"NSG1");
    bytes[4..6].copy_from_slice(&MANIFEST_VERSION.to_le_bytes());
    bytes[6] = slot;
    bytes[7] = chunk_count as u8;
    bytes[8..16].copy_from_slice(&generation.to_le_bytes());
    bytes[16..20].copy_from_slice(&(snapshot.len() as u32).to_le_bytes());
    bytes[20..28].copy_from_slice(&checksum(snapshot).to_le_bytes());
    let manifest_checksum = checksum(&bytes[..28]);
    bytes[28..36].copy_from_slice(&manifest_checksum.to_le_bytes());
    Ok(bytes)
}

fn decode_slot_manifest(slot: u8, bytes: &[u8]) -> Result<(u64, usize, usize, u64), BackendError> {
    if bytes.len() != MANIFEST_BYTES
        || bytes.get(..4) != Some(b"NSG1")
        || read_u16(bytes, 4)? != MANIFEST_VERSION
        || *bytes.get(6).ok_or(BackendError::Io)? != slot
        || read_u64(bytes, 28)? != checksum(&bytes[..28])
    {
        return Err(BackendError::Io);
    }
    let generation = read_u64(bytes, 8)?;
    let length = usize::try_from(read_u32(bytes, 16)?).map_err(|_| BackendError::Io)?;
    let chunk_count = usize::from(*bytes.get(7).ok_or(BackendError::Io)?);
    if generation == 0
        || length > MAX_GUEST_SNAPSHOT_BYTES
        || chunk_count != length.div_ceil(GUEST_FILE_BYTES)
        || chunk_count > MAX_GUEST_CHUNKS
    {
        return Err(BackendError::Io);
    }
    Ok((generation, length, chunk_count, read_u64(bytes, 20)?))
}

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x1000_0000_01b3)
    })
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, BackendError> {
    let bytes = bytes.get(offset..offset + 2).ok_or(BackendError::Io)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, BackendError> {
    let bytes = bytes.get(offset..offset + 4).ok_or(BackendError::Io)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, BackendError> {
    let bytes = bytes.get(offset..offset + 8).ok_or(BackendError::Io)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

#[cfg(test)]
mod tests {
    use alloc::{collections::BTreeMap, sync::Arc, vec, vec::Vec};
    use std::sync::Mutex;

    use crate::{
        guest::{
            GuestSnapshotBackend, SnapshotFile, SnapshotFileStore, SnapshotSlot, GUEST_FILE_BYTES,
        },
        BackendError, SnapshotBackend,
    };

    #[derive(Clone, Default)]
    struct MemoryFiles(Arc<Mutex<MemoryState>>);

    #[derive(Default)]
    struct MemoryState {
        files: BTreeMap<(SnapshotSlot, SnapshotFile), Vec<u8>>,
        fail_next_manifest_write: bool,
    }

    impl MemoryFiles {
        fn corrupt(&self, slot: SnapshotSlot, byte_index: usize) {
            self.0
                .lock()
                .expect("memory files")
                .files
                .get_mut(&(slot, SnapshotFile::Manifest))
                .expect("manifest")
                .get_mut(byte_index)
                .map(|byte| *byte ^= 1)
                .expect("manifest byte");
        }

        fn fail_next_manifest_write(&self) {
            self.0
                .lock()
                .expect("memory files")
                .fail_next_manifest_write = true;
        }
    }

    impl SnapshotFileStore for MemoryFiles {
        fn read_file(
            &mut self,
            slot: SnapshotSlot,
            file: SnapshotFile,
            buffer: &mut [u8; GUEST_FILE_BYTES],
        ) -> Result<Option<usize>, BackendError> {
            let state = self.0.lock().map_err(|_| BackendError::Io)?;
            let Some(bytes) = state.files.get(&(slot, file)) else {
                return Ok(None);
            };
            if bytes.len() > buffer.len() {
                return Err(BackendError::Io);
            }
            buffer[..bytes.len()].copy_from_slice(bytes);
            Ok(Some(bytes.len()))
        }

        fn write_file(
            &mut self,
            slot: SnapshotSlot,
            file: SnapshotFile,
            bytes: &[u8],
        ) -> Result<(), BackendError> {
            let mut state = self.0.lock().map_err(|_| BackendError::Io)?;
            if file == SnapshotFile::Manifest && state.fail_next_manifest_write {
                state.fail_next_manifest_write = false;
                return Err(BackendError::Io);
            }
            state.files.insert((slot, file), bytes.to_vec());
            Ok(())
        }

        fn remove_file(
            &mut self,
            slot: SnapshotSlot,
            file: SnapshotFile,
        ) -> Result<(), BackendError> {
            self.0
                .lock()
                .map_err(|_| BackendError::Io)?
                .files
                .remove(&(slot, file));
            Ok(())
        }

        fn flush(&mut self) -> Result<(), BackendError> {
            Ok(())
        }
    }

    #[test]
    fn declining_manifest_publication_keeps_the_previous_committed_generation() {
        let files = MemoryFiles::default();
        let mut backend = GuestSnapshotBackend::new(files.clone());
        backend.write_snapshot(b"committed").unwrap();

        let candidate = b"candidate";
        let error = backend
            .write_snapshot_with_manifest(candidate, |store, slot, _| {
                let mut chunk: [u8; GUEST_FILE_BYTES] = [0; GUEST_FILE_BYTES];
                assert_eq!(
                    store.read_file(slot, SnapshotFile::Chunk(0), &mut chunk)?,
                    Some(candidate.len()),
                );
                assert_eq!(&chunk[..candidate.len()], candidate);
                assert_eq!(
                    store.read_file(slot, SnapshotFile::Manifest, &mut chunk)?,
                    None
                );
                Err(BackendError::Io)
            })
            .unwrap_err();
        assert_eq!(error, BackendError::RecoveryRequired);

        let mut reopened = GuestSnapshotBackend::reopen_fenced(files).unwrap();
        assert_eq!(
            reopened.load_committed_snapshot().unwrap(),
            Some((1, b"committed".to_vec())),
        );
        reopened.write_snapshot(candidate).unwrap();
        assert_eq!(
            reopened.load_committed_snapshot().unwrap(),
            Some((2, candidate.to_vec())),
        );
    }

    #[test]
    fn two_slot_snapshot_recovers_previous_generation_after_corruption() {
        let files = MemoryFiles::default();
        let mut backend = GuestSnapshotBackend::new(files.clone());
        let first = b"first persisted search index";
        let second = vec![0x5a; 2500];
        assert_eq!(backend.load_committed_snapshot().unwrap(), None);
        backend.write_snapshot(first).unwrap();
        backend.write_snapshot(&second).unwrap();

        let mut remounted = GuestSnapshotBackend::new(files.clone());
        assert_eq!(remounted.load_snapshot().unwrap(), Some(second.clone()));
        assert_eq!(
            remounted.load_committed_snapshot().unwrap(),
            Some((2, second))
        );
        files.corrupt(SnapshotSlot::B, 20);

        let mut recovered = GuestSnapshotBackend::new(files);
        assert_eq!(
            recovered.load_committed_snapshot().unwrap(),
            Some((1, first.to_vec()))
        );
    }

    #[test]
    fn reopened_search_reports_the_generation_used_for_authorized_results() {
        use crate::{
            AccessContext, MetadataRecord, ObjectKind, SearchQuery, SearchService,
            VisibilityFilter, Workspace,
        };
        use nagi_model::{AppId, AppSessionId, ObjectId};

        struct CurrentCaller;
        impl VisibilityFilter for CurrentCaller {
            fn can_read_object(&self, access: AccessContext, _: &MetadataRecord) -> bool {
                access.app_id == Some(AppId(1))
            }
            fn can_read_workspace(&self, _: AccessContext, _: &Workspace) -> bool {
                false
            }
        }

        let files = MemoryFiles::default();
        let (mut service, generation) = SearchService::open_with_committed_generation(
            GuestSnapshotBackend::new(files.clone()),
            CurrentCaller,
        )
        .unwrap();
        assert_eq!(generation, None);

        let id = ObjectId(42);
        service
            .upsert_record(MetadataRecord::new(
                id,
                ObjectKind::File,
                "Report before rename",
            ))
            .unwrap();
        service
            .upsert_record(MetadataRecord::new(
                id,
                ObjectKind::File,
                "Report after rename",
            ))
            .unwrap();
        drop(service);

        let allowed = AccessContext::for_application(AppId(1), AppSessionId(2));
        let denied = AccessContext::for_application(AppId(2), AppSessionId(3));
        let query = SearchQuery {
            text: Some("Report".into()),
            ..SearchQuery::default()
        };
        for (expected_generation, title) in
            [(2, "Report after rename"), (1, "Report before rename")]
        {
            let (reopened, generation) = SearchService::open_with_committed_generation(
                GuestSnapshotBackend::new(files.clone()),
                CurrentCaller,
            )
            .unwrap();
            assert_eq!(generation, Some(expected_generation));
            let results = reopened.search(allowed, &query).unwrap();
            assert_eq!(results.objects.len(), 1);
            let record = &results.objects[0].record;
            assert_eq!(record.object_id, id);
            assert_eq!(record.title, title);
            assert!(reopened.search(denied, &query).unwrap().objects.is_empty());
            if expected_generation == 2 {
                files.corrupt(SnapshotSlot::B, 20);
            }
        }
    }

    #[test]
    fn returned_file_store_preserves_generations_and_drops_obsolete_chunks() {
        let mut backend = GuestSnapshotBackend::new(MemoryFiles::default());
        let first = vec![0x11; super::MAX_GUEST_SNAPSHOT_BYTES];
        backend.write_snapshot(&first).unwrap();
        assert_eq!(backend.load_snapshot().unwrap(), Some(first));
        let mut second = vec![0x22; GUEST_FILE_BYTES];
        second.push(0x33);
        backend.write_snapshot(&second).unwrap();

        let mut remounted = GuestSnapshotBackend::new(backend.into_file_store());
        assert_eq!(remounted.load_snapshot().unwrap().as_ref(), Some(&second));
        // The third generation reuses A, which previously filled every chunk.
        let third = b"short";
        remounted.write_snapshot(third).unwrap();
        let mut files = remounted.into_file_store();
        let mut buffer = [0; GUEST_FILE_BYTES];
        for index in 1..super::MAX_GUEST_CHUNKS {
            assert_eq!(
                files.read_file(
                    SnapshotSlot::A,
                    SnapshotFile::Chunk(index as u8),
                    &mut buffer
                ),
                Ok(None)
            );
        }

        let mut latest = GuestSnapshotBackend::new(files);
        assert_eq!(latest.load_snapshot().unwrap(), Some(third.to_vec()));
        let files = latest.into_file_store();
        files.corrupt(SnapshotSlot::A, 20);
        let mut recovered = GuestSnapshotBackend::new(files);
        assert_eq!(recovered.load_snapshot().unwrap(), Some(second));
    }

    #[test]
    fn failed_manifest_commit_keeps_the_previous_snapshot_recoverable() {
        let files = MemoryFiles::default();
        let mut backend = GuestSnapshotBackend::new(files.clone());
        let first = b"first generation";
        let second = b"second generation";
        let attempted = b"uncommitted third generation";
        backend.write_snapshot(first).unwrap();
        backend.write_snapshot(second).unwrap();
        files.fail_next_manifest_write();
        assert_eq!(
            backend.write_snapshot(attempted),
            Err(BackendError::RecoveryRequired)
        );

        let mut recovered = GuestSnapshotBackend::new(files);
        assert_eq!(recovered.load_snapshot().unwrap(), Some(second.to_vec()));
    }

    #[test]
    fn generation_exhaustion_preserves_both_snapshot_slots() {
        let mut files = MemoryFiles::default();
        let mut backend = GuestSnapshotBackend::new(files.clone());
        let first = b"previous";
        backend.write_snapshot(first).unwrap();
        let manifest =
            super::encode_slot_manifest(SnapshotSlot::A.index(), u64::MAX - 1, first).unwrap();
        files
            .write_file(SnapshotSlot::A, SnapshotFile::Manifest, &manifest)
            .unwrap();

        let last = b"last";
        backend.write_snapshot(last).unwrap();
        let before = files.0.lock().unwrap().files.clone();
        assert_eq!(backend.write_snapshot(b"overflow"), Err(BackendError::Io));
        assert_eq!(files.0.lock().unwrap().files, before);
        let mut reopened = GuestSnapshotBackend::new(files.clone());
        assert_eq!(reopened.load_snapshot().unwrap(), Some(last.to_vec()));

        files.corrupt(SnapshotSlot::B, 20);
        assert_eq!(
            GuestSnapshotBackend::new(files).load_snapshot().unwrap(),
            Some(first.to_vec())
        );
    }

    #[test]
    fn guest_snapshot_limit_does_not_replace_the_last_valid_generation() {
        let files = MemoryFiles::default();
        let mut backend = GuestSnapshotBackend::new(files.clone());
        let valid = b"still recoverable";
        backend.write_snapshot(valid).unwrap();
        assert_eq!(
            backend.write_snapshot(&vec![0; super::MAX_GUEST_SNAPSHOT_BYTES + 1]),
            Err(BackendError::SnapshotTooLarge)
        );
        let mut remounted = GuestSnapshotBackend::new(files);
        assert_eq!(remounted.load_snapshot().unwrap(), Some(valid.to_vec()));
    }
}
