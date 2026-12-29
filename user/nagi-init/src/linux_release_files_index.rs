//! Candidate adapter for the existing SearchService snapshot format and the
//! reserved Files index directory. Its lifetime is bounded by the owner lock.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

#[cfg(test)]
use nagi_files::{
    CapabilityAuthorizer, FilesError, FilesSearchProvider, FilesService, FilesystemProvider,
};
use nagi_files::{DurableResourceId, DurableSearchRecord, EntryKind, Location};
#[cfg(test)]
use nagi_model::AppSessionId;
use nagi_model::{AppId, ObjectId};
use nagi_profile_volume_notes_owner::{FilesRootView, FilesSearchIndexView};
use nagi_search::{
    encode_metadata_records, BackendError, GuestSnapshotBackend, MetadataRecord, ObjectKind,
    SnapshotFile, SnapshotFileStore, SnapshotSlot, VisibilityScope, GUEST_FILE_BYTES,
};

#[cfg(test)]
use nagi_search::{AccessContext, SearchQuery, SearchService, VisibilityFilter, Workspace};

const FILES_DURABLE_ID: &str = "files.durable_id";
pub(super) const MAX_INDEX_ENTRIES: usize = 32;

#[derive(Debug, Eq, PartialEq)]
struct IndexedFilesReference {
    location: Location,
    owner_id: DurableResourceId,
}

#[cfg(test)]
#[derive(Debug, Eq, PartialEq)]
struct CommittedFilesCandidates {
    generation: u64,
    references: Vec<IndexedFilesReference>,
}

#[cfg(test)]
impl CommittedFilesCandidates {
    /// Consume the handle-free index result after releasing the index lock.
    /// The Files service applies its current session-bound owner policy.
    fn recheck<P: FilesystemProvider, A: CapabilityAuthorizer>(
        self,
        files: &mut FilesService<P, A>,
        query: &str,
        limit: usize,
        check_active: &mut dyn FnMut() -> Result<(), FilesError>,
    ) -> Result<(u64, Vec<DurableSearchRecord>), FilesError> {
        let results = FilesSearchProvider::default().recheck_indexed_candidates(
            files,
            self.references
                .iter()
                .map(|entry| (&entry.location, entry.owner_id)),
            query,
            limit,
            check_active,
        )?;
        Ok((self.generation, results))
    }
}

fn indexed_files_reference(record: &MetadataRecord) -> Option<IndexedFilesReference> {
    if record.kind != ObjectKind::File
        || record.visibility != VisibilityScope::Private
        || record.source_app != Some(AppId::from_identifier(b"org.nagi.files"))
    {
        return None;
    }
    let location = Location::parse(record.location.as_deref()?).ok()?;
    if location.is_root() {
        return None;
    }
    let owner_id = DurableResourceId::from_owner_id(record.attributes.get(FILES_DURABLE_ID)?)?;
    Some(IndexedFilesReference { location, owner_id })
}

#[cfg(test)]
struct FilesIndexVisibility<V>(V);

#[cfg(test)]
impl<V: VisibilityFilter> VisibilityFilter for FilesIndexVisibility<V> {
    fn can_read_object(&self, access: AccessContext, record: &MetadataRecord) -> bool {
        self.0.can_read_object(access, record) && indexed_files_reference(record).is_some()
    }

    fn can_read_workspace(&self, _: AccessContext, _: &Workspace) -> bool {
        false
    }
}

#[cfg(test)]
struct FilesLaunchVisibility(AppSessionId);

#[cfg(test)]
impl VisibilityFilter for FilesLaunchVisibility {
    fn can_read_object(&self, access: AccessContext, _: &MetadataRecord) -> bool {
        access.app_id == Some(AppId::from_identifier(b"org.nagi.files"))
            && access.app_session_id == Some(self.0)
    }

    fn can_read_workspace(&self, _: AccessContext, _: &Workspace) -> bool {
        false
    }
}

#[cfg(test)]
fn read_search_hints(
    root: &FilesRootView<'_>,
    app: AppId,
    session: AppSessionId,
) -> io::Result<BTreeMap<Location, DurableResourceId>> {
    let access = AccessContext::for_application(app, session);
    Ok(
        read_committed_candidates(root, access, FilesLaunchVisibility(session))?
            .into_iter()
            .flat_map(|snapshot| snapshot.references)
            .map(|entry| (entry.location, entry.owner_id))
            .collect(),
    )
}

/// Return handle-free candidates from the same verified generation. The
/// caller rechecks the Files owner policy after this lock has been released.
#[cfg(test)]
fn read_committed_candidates(
    root: &FilesRootView<'_>,
    access: AccessContext,
    visibility: impl VisibilityFilter,
) -> io::Result<Option<CommittedFilesCandidates>> {
    match root.with_search_index_directory(|index| {
        let backend = reopen_index(index)?;
        let (search, generation) = SearchService::open_with_committed_generation(
            backend,
            FilesIndexVisibility(visibility),
        )
        .map_err(|error| {
            io::Error::other(format!("could not open Files search index: {error:?}"))
        })?;
        let Some(generation) = generation else {
            return Ok(None);
        };
        // The stored fields may predate a tag or metadata change. Load all
        // visible Files references and apply the live Files matcher later.
        let reply = search
            .search(
                access,
                &SearchQuery {
                    limit: MAX_INDEX_ENTRIES + 1,
                    ..SearchQuery::default()
                },
            )
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, format!("{error:?}")))?;
        if reply.objects.len() > MAX_INDEX_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many Files index entries",
            ));
        }
        let references = reply
            .objects
            .iter()
            .filter_map(|hit| indexed_files_reference(&hit.record))
            .collect();
        Ok(Some(CommittedFilesCandidates {
            generation,
            references,
        }))
    }) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result,
    }
}

/// Project the owner inventory into a private, metadata-only snapshot.
pub(super) fn inventory_records(
    mut inventory: Vec<DurableSearchRecord>,
) -> io::Result<Vec<MetadataRecord>> {
    inventory.sort_unstable_by(|left, right| left.location.cmp(&right.location));
    let mut identities = BTreeSet::new();
    let mut locations = BTreeSet::new();
    let mut records = Vec::with_capacity(inventory.len());
    for entry in inventory {
        if !matches!(entry.kind, EntryKind::File | EntryKind::Folder)
            || entry.location.is_root()
            || !identities.insert(entry.resource_id)
            || !locations.insert(entry.location.clone())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid or repeated Files index entry",
            ));
        }

        // Search keys are local to this snapshot. Only the owner ID can
        // resolve an entry after the snapshot lock is released.
        let mut record = MetadataRecord::new(
            ObjectId(records.len() as u64 + 1),
            ObjectKind::File,
            entry.title,
        );
        record.location = Some(entry.location.as_str().into());
        record.source_app = Some(AppId::from_identifier(b"org.nagi.files"));
        record.modified_at = entry.modified_at;
        record
            .attributes
            .insert(FILES_DURABLE_ID.into(), entry.resource_id.to_string());
        records.push(record);
    }
    Ok(records)
}

pub(super) fn search_hints_from_inventory(
    records: &[MetadataRecord],
) -> BTreeMap<Location, DurableResourceId> {
    records
        .iter()
        .filter_map(indexed_files_reference)
        .map(|entry| (entry.location, entry.owner_id))
        .collect()
}

pub(super) struct IndexBaseline(Option<(u64, Vec<u8>)>);

/// Observe the committed contents before collecting an inventory. Exact bytes
/// distinguish two different snapshots even if recovery reused a generation.
pub(super) fn read_index_baseline(root: &FilesRootView<'_>) -> io::Result<IndexBaseline> {
    match root.with_search_index_directory(|index| {
        reopen_index(index)?
            .load_committed_snapshot()
            .map(IndexBaseline)
            .map_err(index_storage_error)
    }) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(IndexBaseline(None)),
        result => result,
    }
}

/// Stage the complete metadata before locking the index. Reject inventory
/// collected against a different snapshot before touching either slot.
pub(super) fn commit_index_records(
    root: &FilesRootView<'_>,
    baseline: &IndexBaseline,
    records: impl IntoIterator<Item = MetadataRecord>,
    publish: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> io::Result<()> {
    let bytes = encode_metadata_records(records)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}")))?;
    root.with_search_index_update(|index| {
        let mut backend = reopen_index(index)?;
        let committed = backend
            .load_committed_snapshot()
            .map_err(index_storage_error)?;
        if committed != baseline.0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Files search index changed during inventory collection",
            ));
        }
        // A fresh owner reopening unchanged Files data keeps the existing
        // committed generation instead of rewriting identical slot bytes.
        if committed
            .as_ref()
            .is_some_and(|(_, previous)| previous == &bytes)
        {
            return Ok(());
        }
        let mut rejection = None;
        let result = backend.write_snapshot_with_manifest(&bytes, |store, slot, manifest| {
            let name = slot_file_name(slot, SnapshotFile::Manifest)?;
            store
                .0
                .write_file_with_publish(name, manifest, |replace| {
                    let mut started = false;
                    let result = publish(&mut || {
                        started = true;
                        replace()
                    });
                    if !started {
                        let kind = result
                            .err()
                            .map_or(io::ErrorKind::PermissionDenied, |error| error.kind());
                        rejection = Some(kind);
                        return Err(kind.into());
                    }
                    result
                })
                .map_err(|_| BackendError::Io)
        });
        match rejection {
            Some(error) => Err(error.into()),
            None => result.map_err(index_storage_error),
        }
    })
}

fn reopen_index(
    index: FilesSearchIndexView<'_>,
) -> io::Result<GuestSnapshotBackend<FilesIndexSnapshot<'_>>> {
    GuestSnapshotBackend::reopen_fenced(FilesIndexSnapshot(index)).map_err(index_storage_error)
}

fn index_storage_error(error: BackendError) -> io::Error {
    let kind = match error {
        BackendError::RecoveryRequired => io::ErrorKind::Interrupted,
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, format!("Files search index: {error:?}"))
}

struct FilesIndexSnapshot<'index>(FilesSearchIndexView<'index>);

fn slot_file_name(slot: SnapshotSlot, file: SnapshotFile) -> Result<&'static str, BackendError> {
    let (manifest, chunks) = match slot {
        SnapshotSlot::A => ("am", ["a0", "a1", "a2", "a3"]),
        SnapshotSlot::B => ("bm", ["b0", "b1", "b2", "b3"]),
    };
    match file {
        SnapshotFile::Manifest => Ok(manifest),
        SnapshotFile::Chunk(chunk) => chunks
            .get(usize::from(chunk))
            .copied()
            .ok_or(BackendError::Io),
    }
}

impl SnapshotFileStore for FilesIndexSnapshot<'_> {
    fn read_file(
        &mut self,
        slot: SnapshotSlot,
        file: SnapshotFile,
        buffer: &mut [u8; GUEST_FILE_BYTES],
    ) -> Result<Option<usize>, BackendError> {
        self.0
            .read_file(slot_file_name(slot, file)?, buffer)
            .map_err(|_| BackendError::Io)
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
        self.0
            .write_file(slot_file_name(slot, file)?, bytes)
            .map_err(|_| BackendError::Io)
    }

    fn remove_file(&mut self, slot: SnapshotSlot, file: SnapshotFile) -> Result<(), BackendError> {
        self.0
            .remove_file(slot_file_name(slot, file)?)
            .map_err(|_| BackendError::Io)
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.0.sync().map_err(|_| BackendError::Io)
    }
}

#[test]
fn files_index_slot_names_are_disjoint_and_bounded() {
    use std::collections::BTreeSet;

    let mut names = BTreeSet::new();
    for slot in [SnapshotSlot::A, SnapshotSlot::B] {
        assert!(names.insert(slot_file_name(slot, SnapshotFile::Manifest).unwrap()));
        for chunk in 0..4 {
            assert!(names.insert(slot_file_name(slot, SnapshotFile::Chunk(chunk)).unwrap()));
        }
        assert_eq!(
            slot_file_name(slot, SnapshotFile::Chunk(4)),
            Err(BackendError::Io)
        );
    }
    assert_eq!(names.len(), 10);
}

#[test]
fn files_index_candidate_requires_the_explicit_files_owner_reference() {
    let mut record = MetadataRecord::new(nagi_model::ObjectId(9), ObjectKind::File, "name");
    record.location = Some("name".into());
    record.source_app = Some(AppId::from_identifier(b"org.nagi.files"));
    assert!(indexed_files_reference(&record).is_none());

    let owner_id = "00000000000000000000000000000051";
    record
        .attributes
        .insert(FILES_DURABLE_ID.into(), owner_id.into());
    let reference = indexed_files_reference(&record).unwrap();
    assert_eq!(reference.owner_id.to_string(), owner_id);
    assert_eq!(reference.location, Location::parse("name").unwrap());

    record.source_app = Some(AppId::from_identifier(b"org.nagi.notes"));
    assert!(indexed_files_reference(&record).is_none());
}

#[test]
fn files_index_projects_private_owner_metadata_and_rejects_duplicate_entries() {
    let entry = DurableSearchRecord {
        resource_id: DurableResourceId::from_owner_id("00000000000000000000000000000051").unwrap(),
        title: "却下済み".into(),
        location: Location::parse("確認/却下済み").unwrap(),
        kind: EntryKind::Folder,
        modified_at: Some(42),
    };
    let records = inventory_records(vec![entry.clone()]).unwrap();
    let record = &records[0];
    assert_eq!(
        search_hints_from_inventory(&records),
        BTreeMap::from([(entry.location.clone(), entry.resource_id)]),
    );
    assert_eq!(record.object_id, ObjectId(1));
    assert_eq!(record.title, entry.title);
    assert_eq!(record.modified_at, entry.modified_at);
    assert_eq!(record.visibility, nagi_search::VisibilityScope::Private);
    assert_eq!(
        indexed_files_reference(record).unwrap(),
        IndexedFilesReference {
            location: entry.location.clone(),
            owner_id: entry.resource_id,
        }
    );

    let mut replacement = entry.clone();
    replacement.resource_id =
        DurableResourceId::from_owner_id("00000000000000000000000000000052").unwrap();
    assert_eq!(
        inventory_records(vec![entry.clone(), replacement])
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData,
    );
    let mut other = entry.clone();
    other.location = Location::parse("another").unwrap();
    other.resource_id =
        DurableResourceId::from_owner_id("00000000000000000000000000000053").unwrap();
    let ordered = inventory_records(vec![other.clone(), entry.clone()]).unwrap();
    let reversed = inventory_records(vec![entry.clone(), other.clone()]).unwrap();
    assert_eq!(ordered, reversed);
    assert_eq!(
        ordered[0].location.as_deref(),
        Some(other.location.as_str())
    );

    let mut moved = entry.clone();
    moved.location = Location::parse("移動先/却下済み").unwrap();
    assert_eq!(
        inventory_records(vec![entry, moved]).unwrap_err().kind(),
        io::ErrorKind::InvalidData,
    );
}

#[test]
#[ignore = "requires a root-owned Linux Files Data fixture"]
fn files_index_reopens_the_committed_search_generation_under_a_new_lock() {
    use nagi_model::{AppSessionId, ObjectId, UserId};
    use nagi_profile_volume_notes_owner::{
        AppStorageKind, ProfileFilesRoot, ProfileVolumeAppOwner,
    };
    use rustix::fs::{statx, AtFlags, StatxFlags};
    use std::fs::{self, DirBuilder, File};
    use std::io::Write;
    use std::os::unix::fs::DirBuilderExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};

    #[derive(Clone, Copy)]
    struct FixtureVisibility(AppSessionId);
    impl VisibilityFilter for FixtureVisibility {
        fn can_read_object(&self, access: AccessContext, _: &MetadataRecord) -> bool {
            access.app_id == Some(AppId(1)) && access.app_session_id == Some(self.0)
        }

        fn can_read_workspace(&self, _: AccessContext, _: &Workspace) -> bool {
            false
        }
    }

    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    let path = std::env::temp_dir().join(format!("nagi-files-index-data-{}", std::process::id()));
    DirBuilder::new().mode(0o700).create(&path).unwrap();
    let fixture = Fixture(path);
    const ORIGINAL_PROFILE: &str = "profile_files_search_index";
    const ORIGINAL_PRINCIPAL: &str = "principal_files_search_index";
    fn attach(
        path: &Path,
        user: UserId,
        profile: &str,
        principal: &str,
    ) -> (ProfileVolumeAppOwner, ProfileFilesRoot) {
        let data = File::open(path).unwrap();
        let mount = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let mut owner = ProfileVolumeAppOwner::pending_for(AppStorageKind::UserFiles);
        owner
            .attach_linux_profile(&data, mount, &[0x73; 32], user, profile, principal)
            .expect("attach the Files search index fixture to the Data profile");
        let root = owner
            .issue_files_root()
            .expect("issue the fixture's Files root");
        (owner, root)
    }

    let (initial_owner, root) =
        attach(&fixture.0, UserId(73), ORIGINAL_PROFILE, ORIGINAL_PRINCIPAL);
    let (owner_id, repeated_inventory) = root
        .with_active_root(|root| {
            root.create_file_new(Path::new("first name"), b"indexed file")?;
            let (_, owner_id) = root.observe_durable_entry(Path::new("first name"))?;
            let mut entry = DurableSearchRecord {
                resource_id: DurableResourceId::from_owner_id(&format!("{owner_id:032x}")).unwrap(),
                title: "first name".into(),
                location: Location::parse("first name").unwrap(),
                kind: EntryKind::File,
                modified_at: None,
            };
            let empty = read_index_baseline(&root)?;
            commit_index_records(
                &root,
                &empty,
                inventory_records(vec![entry.clone()])?,
                |replace| replace(),
            )?;
            let initial = read_index_baseline(&root)?;
            assert_eq!(initial.0.as_ref().unwrap().0, 1);

            root.rename_without_replacement(Path::new("first name"), Path::new("second name"))?;
            entry.title = "second name".into();
            entry.location = Location::parse("second name").unwrap();

            // A different producer in the snapshot cannot become a Files reference.
            let mut unrelated = MetadataRecord::new(ObjectId(2), ObjectKind::File, "name");
            unrelated.source_app = Some(AppId::from_identifier(b"org.nagi.notes"));
            let mut records = inventory_records(vec![entry])?;
            records.push(unrelated);
            assert_eq!(
                commit_index_records(&root, &initial, records.clone(), |_| {
                    assert!(root
                        .metadata(Path::new(".nagi-files/search-index-v1/.bm.tmp"))
                        .is_ok());
                    Err(io::ErrorKind::PermissionDenied.into())
                })
                .unwrap_err()
                .kind(),
                io::ErrorKind::PermissionDenied
            );
            assert_eq!(read_index_baseline(&root)?.0, initial.0);

            let (channel, mut peer) = UnixStream::pair()?;
            let request = super::wire::Request::List {
                directory: String::new(),
                trash: false,
                after: None,
                before: None,
            };
            let frame = super::wire::encode_message(&request, super::wire::MAX_REQUEST)?;
            assert_eq!(
                commit_index_records(&root, &initial, records.clone(), |replace| {
                    peer.write_all(&frame)?;
                    super::index_channel_is_idle(&channel)?;
                    replace()
                })
                .unwrap_err()
                .kind(),
                io::ErrorKind::WouldBlock,
            );
            assert_eq!(read_index_baseline(&root)?.0, initial.0);
            assert!(matches!(
                super::wire::read_message(&channel, super::wire::MAX_REQUEST)?,
                super::wire::Request::List { trash: false, .. }
            ));

            commit_index_records(&root, &initial, records.clone(), |replace| replace())?;
            let current = read_index_baseline(&root)?;
            assert_eq!(current.0.as_ref().unwrap().0, 2);
            assert_eq!(
                commit_index_records(&root, &initial, [], |replace| replace())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
            assert_eq!(read_index_baseline(&root)?.0, current.0);

            let invalid = MetadataRecord::new(ObjectId(3), ObjectKind::File, "");
            assert_eq!(
                commit_index_records(&root, &current, [invalid], |replace| replace())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
            Ok::<_, io::Error>((
                DurableResourceId::from_owner_id(&format!("{owner_id:032x}")).unwrap(),
                records,
            ))
        })
        .unwrap()
        .unwrap();

    let previous_session = AppSessionId(1);
    let resumed_session = AppSessionId(2);
    let before_restart = root
        .with_active_root(|root| {
            read_committed_candidates(
                &root,
                AccessContext::for_application(AppId(1), previous_session),
                FixtureVisibility(previous_session),
            )
        })
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(before_restart.generation, 2);

    drop(root);
    drop(initial_owner);
    let (other_owner, other_root) = attach(
        &fixture.0,
        UserId(74),
        "profile_files_search_other",
        "principal_files_search_other",
    );
    let files_app = AppId::from_identifier(b"org.nagi.files");
    other_root
        .with_active_root(|other| {
            // This profile shares the Data volume and can have the same
            // relative name without seeing the original profile's index.
            let filename = Path::new("second name");
            let location = Location::parse("second name").unwrap();
            other.create_file_new(filename, b"other profile file")?;
            let (_, other_id) = other.observe_durable_entry(filename)?;
            let other_id = DurableResourceId::from_owner_id(&format!("{other_id:032x}")).unwrap();
            assert_ne!(other_id, owner_id);
            let empty = read_index_baseline(&other)?;
            assert!(empty.0.is_none());
            assert!(read_search_hints(&other, files_app, resumed_session)?.is_empty());
            let own_inventory = inventory_records(vec![DurableSearchRecord {
                resource_id: other_id,
                title: "second name".into(),
                location: location.clone(),
                kind: EntryKind::File,
                modified_at: None,
            }])?;
            commit_index_records(&other, &empty, own_inventory, |replace| replace())?;
            assert_eq!(read_index_baseline(&other)?.0.unwrap().0, 1);
            assert_eq!(
                read_search_hints(&other, files_app, resumed_session)?,
                BTreeMap::from([(location, other_id)])
            );
            Ok::<_, io::Error>(())
        })
        .unwrap()
        .unwrap();
    drop(other_root);
    drop(other_owner);

    let (_resumed_owner, root) =
        attach(&fixture.0, UserId(73), ORIGINAL_PROFILE, ORIGINAL_PRINCIPAL);
    let expected_hints = search_hints_from_inventory(&repeated_inventory);
    root.with_active_root(|root| {
        let baseline = read_index_baseline(&root)?;
        commit_index_records(&root, &baseline, repeated_inventory, |_| {
            panic!("identical inventory must keep the committed generation")
        })?;
        assert_eq!(read_index_baseline(&root)?.0, baseline.0);
        Ok::<_, io::Error>(())
    })
    .unwrap()
    .unwrap();
    root.with_active_root(|root| {
        let hints = read_search_hints(&root, files_app, resumed_session)?;
        assert_eq!(hints, expected_hints);
        assert_eq!(
            hints,
            BTreeMap::from([(Location::parse("second name").unwrap(), owner_id)])
        );
        assert!(read_search_hints(&root, AppId(2), resumed_session)?.is_empty());
        Ok::<_, io::Error>(())
    })
    .unwrap()
    .unwrap();
    let visibility = FixtureVisibility(resumed_session);
    let allowed = AccessContext::for_application(AppId(1), resumed_session);
    let denied = AccessContext::for_application(AppId(2), resumed_session);
    let stale = AccessContext::for_application(AppId(1), previous_session);
    let reopened = root
        .with_active_root(|root| read_committed_candidates(&root, allowed, visibility))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reopened, before_restart);
    assert_eq!(
        reopened.references,
        vec![IndexedFilesReference {
            location: Location::parse("second name").unwrap(),
            owner_id,
        }]
    );

    let present = root
        .with_active_root(|root| {
            let owner_id = u128::from_str_radix(&owner_id.to_string(), 16).unwrap();
            root.verify_durable_entry(Path::new("second name"), owner_id)
        })
        .unwrap()
        .unwrap();
    assert_eq!(
        present
            .expect("the persisted candidate names the live entry")
            .kind,
        nagi_profile_volume_notes_owner::FilesRootEntryKind::RegularFile
    );

    let mut files = FilesService::new(
        nagi_files::InMemoryProvider::new(),
        nagi_files::CapabilitySet::from_grants([]),
    );
    let mut live_checks = 0;
    let (generation, visible) = reopened
        .recheck(&mut files, "name", 1, &mut || {
            root.with_active_root(|root| root.with_search_index_directory(|_| Ok(())))
                .unwrap()
                .unwrap();
            live_checks += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(generation, 2);
    assert!(
        visible.is_empty(),
        "current Files permissions deny the indexed reference"
    );
    assert!(live_checks > 1);

    let stale = root
        .with_active_root(|root| read_committed_candidates(&root, stale, visibility))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(stale.generation, 2);
    assert!(stale.references.is_empty());

    let denied = root
        .with_active_root(|root| read_committed_candidates(&root, denied, visibility))
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(denied.generation, 2);
    assert!(denied.references.is_empty());
    let error = denied
        .recheck(&mut files, "name", 1, &mut || {
            Err(FilesError::new(
                nagi_files::FilesErrorKind::PermissionDenied,
            ))
        })
        .unwrap_err();
    assert_eq!(error.kind, nagi_files::FilesErrorKind::PermissionDenied);

    root.with_active_root(|root| {
        let baseline = read_index_baseline(&root)?;
        commit_index_records(&root, &baseline, [], |replace| replace())?;
        let empty = read_committed_candidates(&root, allowed, visibility)?.unwrap();
        assert_eq!(empty.generation, 3);
        assert!(empty.references.is_empty());
        Ok::<_, io::Error>(())
    })
    .unwrap()
    .unwrap();
}
