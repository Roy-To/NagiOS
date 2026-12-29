//! Candidate adapter for the existing SearchService snapshot format and the
//! reserved Files index directory. Its lifetime is bounded by the owner lock.

use nagi_profile_volume_notes_owner::FilesSearchIndexView;
use nagi_search::{BackendError, SnapshotFile, SnapshotFileStore, SnapshotSlot, GUEST_FILE_BYTES};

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
#[ignore = "requires a root-owned Linux Files Data fixture"]
fn files_index_reopens_the_committed_search_generation_under_a_new_lock() {
    use nagi_model::{AppId, AppSessionId, ObjectId, UserId};
    use nagi_profile_volume_notes_owner::{AppStorageKind, ProfileVolumeAppOwner};
    use nagi_search::{
        AccessContext, GuestSnapshotBackend, MetadataRecord, ObjectKind, SearchQuery,
        SearchService, VisibilityFilter, Workspace,
    };
    use rustix::fs::{statx, AtFlags, StatxFlags};
    use std::fs::{self, DirBuilder, File};
    use std::os::unix::fs::DirBuilderExt;
    use std::path::{Path, PathBuf};

    struct FixtureVisibility;
    impl VisibilityFilter for FixtureVisibility {
        fn can_read_object(&self, access: AccessContext, _: &MetadataRecord) -> bool {
            access.app_id == Some(AppId(1))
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
    let data = File::open(&fixture.0).unwrap();
    let mount = statx(&data, c"", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
        .unwrap()
        .stx_mnt_id;
    let mut owner = ProfileVolumeAppOwner::pending_for(AppStorageKind::UserFiles);
    owner
        .attach_linux_profile(
            &data,
            mount,
            &[0x73; 32],
            UserId(73),
            "profile",
            "principal",
        )
        .unwrap();
    let root = owner.issue_files_root().unwrap();
    root.with_active_root(|root| {
        root.create_directory(Path::new(".nagi-files"))?;
        root.create_directory(Path::new(".nagi-files/search-index-v1"))?;
        root.with_search_index_directory(|index| {
            let backend = GuestSnapshotBackend::new(FilesIndexSnapshot(index));
            let (mut search, generation) =
                SearchService::open_with_committed_generation(backend, FixtureVisibility).unwrap();
            assert_eq!(generation, None);
            let id = ObjectId(1);
            search
                .upsert_record(MetadataRecord::new(id, ObjectKind::File, "first name"))
                .unwrap();
            search
                .upsert_record(MetadataRecord::new(id, ObjectKind::File, "second name"))
                .unwrap();
            Ok(())
        })
    })
    .unwrap()
    .unwrap();

    root.with_active_root(|root| {
        root.with_search_index_directory(|index| {
            let backend = GuestSnapshotBackend::new(FilesIndexSnapshot(index));
            let (search, generation) =
                SearchService::open_with_committed_generation(backend, FixtureVisibility).unwrap();
            assert_eq!(generation, Some(2));
            let query = SearchQuery {
                text: Some("name".into()),
                ..SearchQuery::default()
            };
            let allowed = AccessContext::for_application(AppId(1), AppSessionId(2));
            let denied = AccessContext::for_application(AppId(2), AppSessionId(3));
            let reply = search.search(allowed, &query).unwrap();
            assert_eq!(reply.objects.len(), 1);
            assert_eq!(reply.objects[0].record.object_id, ObjectId(1));
            assert_eq!(reply.objects[0].record.title, "second name");
            assert!(search.search(denied, &query).unwrap().objects.is_empty());
            Ok(())
        })
    })
    .unwrap()
    .unwrap();
}
