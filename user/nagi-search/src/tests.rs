use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::String,
    vec,
    vec::Vec,
};
use std::{
    cell::RefCell,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use nagi_model::{AppId, AppSessionId, ObjectId, WorkspaceId};

use crate::model::{MAX_ATTRIBUTES, MAX_ATTRIBUTE_BYTES, MAX_TAGS, MAX_TAG_BYTES};
use crate::{
    adapters::{
        FilesProducerAdapter, PageProducerAdapter, ProducerObject, WorkspaceProducerAdapter,
    },
    codec,
    host::HostFileBackend,
    semantic::{
        Embedding, EmbeddingPurpose, IndexedChunk, SemanticError, VectorIndexError, VectorMatch,
    },
    store::StoreState,
    AccessContext, AttributeMatch, BackendError, DenyAllVisibility, EmbeddingProvider,
    MetadataRecord, MetadataStoreError, ObjectKind, Relation, RelationDirection, RelationKind,
    RelationProvenance, SearchError, SearchMatch, SearchQuery, SearchService, SearchSort,
    SearchTimeRange, SnapshotBackend, VectorIndex, VisibilityFilter, VisibilityScope, Workspace,
    WorkspaceSession, CURRENT_STORE_VERSION,
};

static TEST_PATH_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Default)]
struct MemoryBackend(Arc<Mutex<MemoryState>>);

#[derive(Default)]
struct MemoryState {
    snapshot: Option<Vec<u8>>,
    fail_writes: bool,
}

impl MemoryBackend {
    fn with_snapshot(snapshot: Vec<u8>) -> Self {
        Self(Arc::new(Mutex::new(MemoryState {
            snapshot: Some(snapshot),
            fail_writes: false,
        })))
    }

    fn set_fail_writes(&self, fail: bool) {
        self.0.lock().expect("memory state").fail_writes = fail;
    }
}

impl SnapshotBackend for MemoryBackend {
    fn load_snapshot(&mut self) -> Result<Option<Vec<u8>>, BackendError> {
        Ok(self.0.lock().expect("memory state").snapshot.clone())
    }

    fn write_snapshot(&mut self, snapshot: &[u8]) -> Result<(), BackendError> {
        let mut state = self.0.lock().expect("memory state");
        if state.fail_writes {
            return Err(BackendError::Io);
        }
        state.snapshot = Some(snapshot.to_vec());
        Ok(())
    }
}

#[derive(Clone, Default)]
struct FixtureVisibility {
    denied_objects: BTreeSet<ObjectId>,
    denied_workspaces: BTreeSet<WorkspaceId>,
}

impl VisibilityFilter for FixtureVisibility {
    fn can_read_object(&self, access: AccessContext, record: &MetadataRecord) -> bool {
        if self.denied_objects.contains(&record.object_id) {
            return false;
        }
        match record.visibility {
            VisibilityScope::Public => true,
            VisibilityScope::SourceApplication => record.source_app == access.app_id,
            VisibilityScope::Private => false,
        }
    }

    fn can_read_workspace(&self, access: AccessContext, workspace: &Workspace) -> bool {
        if self.denied_workspaces.contains(&workspace.workspace_id) {
            return false;
        }
        match workspace.visibility {
            VisibilityScope::Public => true,
            VisibilityScope::SourceApplication => workspace.owner_app == access.app_id,
            VisibilityScope::Private => false,
        }
    }

    fn can_read_workspace_session(
        &self,
        access: AccessContext,
        _workspace: &Workspace,
        session: WorkspaceSession,
    ) -> bool {
        access.app_id == Some(session.app_id)
    }
}

struct FixedEmbeddingProvider;

impl EmbeddingProvider for FixedEmbeddingProvider {
    fn embed(&self, _purpose: EmbeddingPurpose, _text: &str) -> Result<Embedding, SemanticError> {
        Embedding::try_from_values_in_space(vec![1.0, 0.0], crate::EmbeddingSpaceId([1; 32]))
    }
}

struct DisabledEmbeddingProvider;

impl EmbeddingProvider for DisabledEmbeddingProvider {
    fn embed(&self, _purpose: EmbeddingPurpose, _text: &str) -> Result<Embedding, SemanticError> {
        Err(SemanticError::ProviderUnavailable)
    }
}

#[derive(Default)]
struct FixtureVectorIndex {
    entries: Vec<VectorMatch>,
    dimensions: Option<usize>,
    permitted_seen: RefCell<Vec<ObjectId>>,
    ignore_allowlist: bool,
    before_return: Option<alloc::boxed::Box<dyn Fn()>>,
}

impl VectorIndex for FixtureVectorIndex {
    fn dimensions(&self) -> Option<usize> {
        self.dimensions
    }

    fn replace_object(
        &mut self,
        object_id: ObjectId,
        chunks: &[IndexedChunk],
    ) -> Result<(), VectorIndexError> {
        let dimensions = chunks.first().map(|chunk| chunk.embedding.dimensions());
        if chunks.iter().any(|chunk| {
            Some(chunk.embedding.dimensions()) != dimensions
                || self
                    .dimensions
                    .is_some_and(|current| current != chunk.embedding.dimensions())
        }) {
            return Err(VectorIndexError::DimensionMismatch);
        }
        self.entries.retain(|entry| entry.object_id != object_id);
        self.entries.extend(chunks.iter().map(|chunk| VectorMatch {
            object_id,
            chunk_ordinal: chunk.chunk.ordinal,
            start_byte: chunk.chunk.start_byte,
            end_byte: chunk.chunk.end_byte,
            similarity: 0.75,
        }));
        if let Some(dimensions) = dimensions {
            self.dimensions = Some(dimensions);
        }
        Ok(())
    }

    fn remove_object(&mut self, object_id: ObjectId) -> Result<(), VectorIndexError> {
        self.entries.retain(|entry| entry.object_id != object_id);
        if self.entries.is_empty() {
            self.dimensions = None;
        }
        Ok(())
    }

    fn search(
        &self,
        _query: &Embedding,
        permitted_objects: &[ObjectId],
        limit: usize,
    ) -> Result<Vec<VectorMatch>, VectorIndexError> {
        // Record exactly what reached the replaceable index boundary. This
        // fixture can also intentionally violate the allowlist to verify the
        // service's independent result check.
        *self.permitted_seen.borrow_mut() = permitted_objects.to_vec();
        let mut matches = self
            .entries
            .iter()
            .copied()
            .filter(|entry| self.ignore_allowlist || permitted_objects.contains(&entry.object_id))
            .collect::<Vec<_>>();
        matches.sort_by(|left, right| {
            right
                .similarity
                .partial_cmp(&left.similarity)
                .unwrap_or(core::cmp::Ordering::Equal)
                .then_with(|| left.object_id.cmp(&right.object_id))
        });
        if !self.ignore_allowlist {
            matches.truncate(limit);
        }
        if let Some(before_return) = &self.before_return {
            before_return();
        }
        Ok(matches)
    }
}

fn public_record(id: u64, title: &str) -> MetadataRecord {
    let mut record = MetadataRecord::new(ObjectId(id), ObjectKind::File, title);
    record.visibility = VisibilityScope::Public;
    record
}

fn public_workspace(id: u64, title: &str) -> Workspace {
    let mut workspace = Workspace::new(WorkspaceId(id), title);
    workspace.visibility = VisibilityScope::Public;
    workspace
}

#[test]
fn metadata_only_snapshot_keeps_the_last_record_and_supports_an_empty_index() {
    let records = [
        public_record(1, "old title"),
        public_record(1, "current title"),
    ];
    let reopen = |bytes| {
        SearchService::open(
            MemoryBackend::with_snapshot(bytes),
            FixtureVisibility::default(),
        )
        .unwrap()
    };
    let latest = reopen(crate::encode_metadata_records(records).unwrap());
    assert_eq!(
        latest.get_object(access(), ObjectId(1)).unwrap().title,
        "current title"
    );
    let empty = reopen(crate::encode_metadata_records([]).unwrap());
    assert!(empty.get_object(access(), ObjectId(1)).is_none());
    assert!(matches!(
        crate::encode_metadata_records([public_record(1, "")]),
        Err(MetadataStoreError::InvalidRecord(
            crate::ModelError::EmptyTitle
        ))
    ));
}

fn service() -> SearchService<MemoryBackend, FixtureVisibility> {
    SearchService::open(MemoryBackend::default(), FixtureVisibility::default()).expect("open")
}

fn access() -> AccessContext {
    AccessContext::for_application(AppId(7), AppSessionId(70))
}

fn result_ids(response: &crate::SearchResponse) -> Vec<ObjectId> {
    response
        .objects
        .iter()
        .map(|hit| hit.record.object_id)
        .collect()
}

fn host_test_path() -> PathBuf {
    let sequence = TEST_PATH_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "nagi-search-test-{}-{sequence}.snapshot",
        std::process::id()
    ))
}

#[test]
fn metadata_location_limit_counts_utf8_bytes_and_preserves_the_last_valid_record() {
    use crate::model::{ModelError, MAX_LOCATION_BYTES};

    let backend = MemoryBackend::default();
    let mut search = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    let mut record = public_record(1, "Document");
    let mut location = "a".repeat(MAX_LOCATION_BYTES - '界'.len_utf8());
    location.push('界');
    assert_eq!(location.len(), MAX_LOCATION_BYTES);
    record.location = Some(location);
    assert_eq!(record.validate(), Ok(()));
    search.upsert_record(record.clone()).unwrap();

    let mut oversized = record.clone();
    oversized.location.as_mut().unwrap().push('x');
    assert_eq!(oversized.validate(), Err(ModelError::LocationTooLong));
    assert_eq!(
        search.upsert_record(oversized),
        Err(MetadataStoreError::InvalidRecord(
            ModelError::LocationTooLong
        ))
    );
    assert_eq!(
        search.get_object_ref(access(), record.object_id),
        Some(&record)
    );
    let reopened = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    assert_eq!(
        reopened.get_object(access(), record.object_id),
        Some(record)
    );
}

#[test]
fn existing_stable_object_id_survives_rename_and_file_store_restart() {
    assert_eq!(CURRENT_STORE_VERSION, 1);
    let path = host_test_path();
    let id = ObjectId(0x1234);
    {
        let mut service =
            SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
                .expect("new host store");
        let mut record = public_record(id.0, "Budget draft.pdf");
        record.location = Some("/files/budget-draft.pdf".into());
        record.modified_at = Some(10);
        service.upsert_record(record).expect("initial metadata");
    }
    {
        let mut service =
            SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
                .expect("restart host store");
        let mut renamed = public_record(id.0, "Budget final.pdf");
        renamed.location = Some("/archive/budget-final.pdf".into());
        renamed.modified_at = Some(20);
        service.upsert_record(renamed).expect("rename metadata");
    }
    let service = SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
        .expect("restart after rename");
    let result = service
        .search(
            access(),
            &SearchQuery {
                text: Some("final".into()),
                ..SearchQuery::default()
            },
        )
        .expect("search renamed item");
    assert_eq!(result_ids(&result), [id]);
    assert_eq!(
        result.objects[0].record.location.as_deref(),
        Some("/archive/budget-final.pdf")
    );
    let old_name = service
        .search(
            access(),
            &SearchQuery {
                text: Some("draft".into()),
                ..SearchQuery::default()
            },
        )
        .expect("search old title");
    assert!(old_name.objects.is_empty());
    std::fs::remove_file(&path).expect("remove test snapshot");
}

#[test]
fn host_failed_rename_cleans_up_and_retries_the_configured_path() {
    let directory = host_test_path();
    std::fs::create_dir(&directory).unwrap();
    let path = directory.join("index.snapshot");
    let mut backend = HostFileBackend::new(&path);
    assert_eq!(backend.path(), path);

    // A directory at the destination lets the temporary write finish but blocks rename.
    std::fs::create_dir(&path).unwrap();
    assert_eq!(backend.write_snapshot(b"rejected"), Err(BackendError::Io));
    assert!(path.is_dir());
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
    assert_eq!(backend.path(), path);

    std::fs::remove_dir(&path).unwrap();
    assert_eq!(backend.load_snapshot(), Ok(None));
    backend.write_snapshot(b"retry").unwrap();
    let mut reopened = HostFileBackend::new(&path);
    assert_eq!(reopened.load_snapshot(), Ok(Some(b"retry".to_vec())));
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(directory).unwrap();
}

#[test]
fn host_restart_persists_relations_workspace_membership_and_metadata_fields() {
    let path = host_test_path();
    {
        let mut service =
            SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
                .expect("new host store");
        let mut origin = public_record(70, "persisted origin");
        origin.tags = vec!["durable".into()];
        origin.attributes.insert("format".into(), "text".into());
        service.upsert_record(origin).unwrap();
        let mut target = public_record(71, "persisted target");
        target.created_at = Some(700);
        service.upsert_record(target).unwrap();
        service
            .add_relation(Relation {
                source: ObjectId(70),
                kind: RelationKind::References,
                target: ObjectId(71),
                provenance: RelationProvenance::User,
            })
            .unwrap();
        let mut workspace = public_workspace(700, "Persisted Workspace");
        workspace.tags = vec!["checkpoint".into()];
        workspace.attributes.insert("state".into(), "saved".into());
        workspace.sessions = vec![WorkspaceSession {
            app_id: AppId(7),
            session_id: AppSessionId(70),
        }];
        workspace.objects = vec![ObjectId(70), ObjectId(71)];
        service.upsert_workspace(workspace).unwrap();
    }

    let service = SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
        .expect("reopen host store");
    let related = service
        .search(
            access(),
            &SearchQuery {
                related_to: Some(ObjectId(70)),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(result_ids(&related), [ObjectId(71)]);
    let workspace = service.get_workspace(access(), WorkspaceId(700)).unwrap();
    assert_eq!(workspace.objects, [ObjectId(70), ObjectId(71)]);
    assert_eq!(workspace.tags, ["checkpoint"]);
    assert_eq!(
        workspace.attributes.get("state").map(String::as_str),
        Some("saved")
    );
    let tagged = service
        .search(
            access(),
            &SearchQuery {
                tags_any: vec!["durable".into()],
                attributes_all: vec![AttributeMatch {
                    key: "format".into(),
                    value: "text".into(),
                }],
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(result_ids(&tagged), [ObjectId(70)]);
    std::fs::remove_file(&path).expect("remove test snapshot");
}

#[test]
fn workspace_reload_requires_strictly_ordered_members_before_resuming_writes() {
    let mut backend = MemoryBackend::default();
    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    let saved = public_workspace(5, "confirmed");
    let id = saved.workspace_id;
    service.upsert_workspace(saved.clone()).unwrap();

    let session = |n| WorkspaceSession {
        app_id: AppId(7),
        session_id: AppSessionId(n),
    };
    let ordered = [1, 2, 3];
    let snapshot = |objects: [u64; 3], sessions: [u64; 3]| {
        let mut state = StoreState::default();
        for n in ordered {
            state.records.insert(ObjectId(n), public_record(n, "file"));
        }
        let mut workspace = public_workspace(5, "updated");
        workspace.objects = objects.map(ObjectId).to_vec();
        workspace.sessions = sessions.map(session).to_vec();
        state.workspaces.insert(id, workspace);
        codec::encode(&state).unwrap()
    };

    // Keep the checksum valid and the first pair ordered in every case.
    for bad in [[1, 2, 2], [1, 3, 2]] {
        for (objects, sessions) in [(bad, ordered), (ordered, bad)] {
            backend
                .write_snapshot(&snapshot(objects, sessions))
                .unwrap();
            assert_eq!(service.reload(), Err(MetadataStoreError::CorruptSnapshot));
            assert_eq!(service.get_workspace(access(), id).as_ref(), Some(&saved));
            assert_eq!(
                service.link_session(id, session(2)),
                Err(MetadataStoreError::Backend(BackendError::RecoveryRequired))
            );
        }
    }

    backend.write_snapshot(&snapshot(ordered, ordered)).unwrap();
    service.reload().unwrap();
    let restored = service.get_workspace(access(), id).unwrap();
    assert_eq!(restored.objects, ordered.map(ObjectId));
    assert_eq!(restored.sessions, ordered.map(session));
    assert_eq!(service.link_session(id, session(2)), Ok(false));
    assert_eq!(service.remove_workspace_object(id, ObjectId(2)), Ok(true));
}

#[test]
fn snapshot_version_checksum_truncation_and_unknown_version_fail_closed() {
    let mut state = StoreState::default();
    state
        .records
        .insert(ObjectId(1), public_record(1, "checked"));
    let valid = codec::encode(&state).expect("encode version one");
    assert!(codec::decode(&valid).is_ok());

    let truncated = &valid[..valid.len() - 1];
    assert_eq!(
        codec::decode(truncated),
        Err(MetadataStoreError::CorruptSnapshot)
    );
    assert_eq!(
        SearchService::open(
            MemoryBackend::with_snapshot(truncated.to_vec()),
            FixtureVisibility::default()
        )
        .err(),
        Some(MetadataStoreError::CorruptSnapshot)
    );

    let mut checksum_mismatch = valid.clone();
    *checksum_mismatch.last_mut().expect("payload byte") ^= 0x80;
    assert_eq!(
        codec::decode(&checksum_mismatch),
        Err(MetadataStoreError::CorruptSnapshot)
    );
    assert_eq!(
        SearchService::open(
            MemoryBackend::with_snapshot(checksum_mismatch.clone()),
            FixtureVisibility::default()
        )
        .err(),
        Some(MetadataStoreError::CorruptSnapshot)
    );

    let mut unsupported = valid;
    unsupported[8..10].copy_from_slice(&2_u16.to_le_bytes());
    assert_eq!(
        codec::decode(&unsupported),
        Err(MetadataStoreError::UnsupportedVersion(2))
    );
    assert_eq!(
        SearchService::open(
            MemoryBackend::with_snapshot(unsupported),
            FixtureVisibility::default()
        )
        .err(),
        Some(MetadataStoreError::UnsupportedVersion(2))
    );
    assert_eq!(
        codec::decode(b"not a metadata snapshot"),
        Err(MetadataStoreError::CorruptSnapshot)
    );
}

#[test]
fn failed_snapshot_write_does_not_publish_in_memory_mutation() {
    let mut backend = MemoryBackend::default();
    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    let existing = public_record(5, "confirmed");
    service.upsert_record(existing.clone()).unwrap();
    let saved = backend.load_snapshot().unwrap();

    backend.set_fail_writes(true);
    for id in [5, 6] {
        assert_eq!(
            service.upsert_record(public_record(id, "not committed")),
            Err(MetadataStoreError::Backend(BackendError::Io))
        );
    }
    assert_eq!(backend.load_snapshot().unwrap(), saved);
    assert_eq!(service.get_object(access(), ObjectId(5)), Some(existing));
    assert_eq!(service.get_object(access(), ObjectId(6)), None);

    backend.set_fail_writes(false);
    let replacement = public_record(5, "confirmed replacement");
    service.upsert_record(replacement.clone()).unwrap();
    let reopened = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    assert_eq!(
        reopened.get_object(access(), ObjectId(5)),
        Some(replacement)
    );
    assert_eq!(reopened.get_object(access(), ObjectId(6)), None);
}

#[test]
fn failed_delete_preserves_links_and_membership_until_a_durable_retry() {
    let mut backend = MemoryBackend::default();
    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    let mut record = public_record(1, "member");
    record.modified_at = Some(90);
    let id = record.object_id;
    let other = ObjectId(2);
    service.upsert_record(record.clone()).unwrap();
    service
        .upsert_record(public_record(other.0, "peer"))
        .unwrap();
    service
        .add_relation(Relation {
            source: id,
            target: other,
            kind: RelationKind::References,
            provenance: RelationProvenance::Application,
        })
        .unwrap();
    let mut group = public_workspace(3, "group");
    group.objects = vec![id, other];
    service.upsert_workspace(group.clone()).unwrap();
    let saved = backend.load_snapshot().unwrap();

    backend.set_fail_writes(true);
    assert_eq!(
        service.remove_record(id, 100),
        Err(MetadataStoreError::Backend(BackendError::Io))
    );
    assert!(!service.requires_reload());
    assert_eq!(backend.load_snapshot().unwrap(), saved);
    assert_eq!(service.get_object(access(), id), Some(record));
    assert_eq!(
        service.get_workspace(access(), group.workspace_id).as_ref(),
        Some(&group)
    );
    assert_eq!(
        service.related_objects(access(), id, RelationDirection::Outgoing, 1, 10),
        Ok(vec![other])
    );

    drop(service);

    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    let query = SearchQuery {
        text: Some("member".into()),
        modified: Some(SearchTimeRange::new(Some(90), Some(90))),
        ..SearchQuery::default()
    };
    assert_eq!(result_ids(&service.search(access(), &query).unwrap()), [id]);
    assert_eq!(
        service.related_objects(access(), id, RelationDirection::Outgoing, 1, 10),
        Ok(vec![other])
    );

    assert_eq!(
        service.get_workspace(access(), group.workspace_id).as_ref(),
        Some(&group)
    );
    let mut inaccessible = FixtureVisibility::default();
    inaccessible.denied_objects.insert(id);
    let filtered = SearchService::open(backend.clone(), inaccessible).unwrap();
    assert_eq!(
        filtered.search(access(), &query).unwrap(),
        crate::SearchResponse::default()
    );
    assert!(filtered.get_object(access(), id).is_none());
    drop(filtered);

    backend.set_fail_writes(false);
    assert_eq!(service.remove_record(id, 200), Ok(true));
    let persisted = codec::decode(&backend.load_snapshot().unwrap().unwrap()).unwrap();
    assert_eq!(persisted.records[&id].tombstoned_at, Some(200));
    assert!(persisted.relations.is_empty());
    assert_eq!(persisted.workspaces[&group.workspace_id].objects, [other]);
    let reopened = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    assert_eq!(reopened.get_object(access(), id), None);
    assert_eq!(
        reopened.search(access(), &query).unwrap(),
        crate::SearchResponse::default()
    );
    assert_eq!(
        reopened.related_objects(access(), other, RelationDirection::Incoming, 1, 10),
        Ok(Vec::new())
    );
    group.objects = vec![other];
    assert_eq!(
        reopened.get_workspace(access(), group.workspace_id),
        Some(group)
    );
}

#[test]
fn relations_are_unique_queryable_removable_and_tombstone_cleaned() {
    let mut service = service();
    for id in 1..=3 {
        service
            .upsert_record(public_record(id, &format!("object {id}")))
            .unwrap();
    }
    let forward = Relation {
        source: ObjectId(1),
        kind: RelationKind::References,
        target: ObjectId(2),
        provenance: RelationProvenance::Application,
    };
    assert_eq!(service.add_relation(forward), Ok(true));
    assert_eq!(service.add_relation(forward), Ok(false));
    let cycle = Relation {
        source: ObjectId(2),
        kind: RelationKind::RelatedTo,
        target: ObjectId(3),
        provenance: RelationProvenance::User,
    };
    service.add_relation(cycle).unwrap();
    service
        .add_relation(Relation {
            source: ObjectId(3),
            kind: RelationKind::Contains,
            target: ObjectId(1),
            provenance: RelationProvenance::User,
        })
        .unwrap();

    let outgoing = service
        .related_objects(access(), ObjectId(1), RelationDirection::Outgoing, 1, 10)
        .unwrap();
    assert_eq!(outgoing, [ObjectId(2)]);
    let transitive = service
        .related_objects(access(), ObjectId(1), RelationDirection::Either, 3, 10)
        .unwrap();
    assert_eq!(transitive, [ObjectId(2), ObjectId(3)]);
    assert_eq!(
        service.related_objects(access(), ObjectId(1), RelationDirection::Either, 0, 10),
        Err(SearchError::InvalidTraversalBound)
    );

    assert_eq!(service.remove_relation(forward), Ok(true));
    assert_eq!(service.remove_relation(forward), Ok(false));
    service.add_relation(forward).unwrap();
    assert_eq!(service.remove_record(ObjectId(2), 77), Ok(true));
    assert_eq!(service.remove_record(ObjectId(2), 78), Ok(false));
    assert_eq!(service.get_object(access(), ObjectId(2)), None);
    assert_eq!(
        service.related_objects(access(), ObjectId(1), RelationDirection::Either, 4, 10),
        Ok(vec![ObjectId(3)])
    );
    service
        .upsert_record(public_record(2, "revived same stable object"))
        .expect("same ID revives");
    assert_eq!(
        service
            .get_object(access(), ObjectId(2))
            .map(|record| record.object_id),
        Some(ObjectId(2))
    );
    assert_eq!(
        service.related_objects(access(), ObjectId(2), RelationDirection::Either, 1, 10),
        Ok(Vec::new()),
        "reviving metadata does not silently restore deleted relations"
    );
}

#[test]
fn workspace_limits_apply_before_deduplication_and_preserve_saved_membership() {
    use crate::model::{ModelError, MAX_WORKSPACE_OBJECTS, MAX_WORKSPACE_SESSIONS};

    let backend = MemoryBackend::default();
    let mut search = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    search.upsert_record(public_record(1, "Member")).unwrap();
    let session = WorkspaceSession {
        app_id: AppId(7),
        session_id: AppSessionId(70),
    };
    let mut saved = public_workspace(5, "Work");
    saved.sessions.push(session);
    saved.objects.push(ObjectId(1));

    // Repeated IDs distinguish the input limits from the stored membership count.
    let mut at_limit = saved.clone();
    at_limit.sessions.resize(MAX_WORKSPACE_SESSIONS, session);
    at_limit.objects.resize(MAX_WORKSPACE_OBJECTS, ObjectId(1));
    assert_eq!(at_limit.validate(), Ok(()));
    search.upsert_workspace(at_limit).unwrap();
    assert_eq!(
        search.get_workspace(access(), saved.workspace_id).as_ref(),
        Some(&saved)
    );

    let mut too_many_sessions = public_workspace(5, "Rejected sessions");
    too_many_sessions.sessions = vec![session; MAX_WORKSPACE_SESSIONS + 1];
    let mut too_many_objects = public_workspace(5, "Rejected objects");
    too_many_objects.objects = vec![ObjectId(1); MAX_WORKSPACE_OBJECTS + 1];
    for (update, error) in [
        (too_many_sessions, ModelError::TooManySessions),
        (too_many_objects, ModelError::TooManyWorkspaceObjects),
    ] {
        assert_eq!(update.validate(), Err(error));
        assert_eq!(
            search.upsert_workspace(update),
            Err(MetadataStoreError::InvalidRecord(error))
        );
        assert_eq!(
            search.get_workspace(access(), saved.workspace_id).as_ref(),
            Some(&saved)
        );
    }
    let reopened = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    assert_eq!(
        reopened.get_workspace(access(), saved.workspace_id),
        Some(saved)
    );
}

#[test]
fn workspace_membership_is_logical_multi_workspace_and_session_scoped() {
    let visibility = FixtureVisibility {
        denied_objects: [ObjectId(11)].into_iter().collect(),
        ..FixtureVisibility::default()
    };
    // Re-open a copy of the committed backend snapshot in a policy-filtered
    // service by applying the same write sequence to the same shared backend.
    let shared_backend = MemoryBackend::default();
    let mut privileged =
        SearchService::open(shared_backend.clone(), FixtureVisibility::default()).unwrap();
    privileged
        .upsert_record(public_record(10, "shared file"))
        .unwrap();
    privileged
        .upsert_record(public_record(11, "denied file"))
        .unwrap();
    let mut first = public_workspace(5, "Work");
    first.objects = vec![ObjectId(10), ObjectId(11)];
    first.sessions = vec![
        WorkspaceSession {
            app_id: AppId(7),
            session_id: AppSessionId(70),
        },
        WorkspaceSession {
            app_id: AppId(8),
            session_id: AppSessionId(80),
        },
    ];
    privileged.upsert_workspace(first).unwrap();
    let mut second = public_workspace(4, "Research");
    second.objects = vec![ObjectId(10)];
    privileged.upsert_workspace(second).unwrap();
    let filtered = SearchService::open(shared_backend, visibility).unwrap();
    let workspace = filtered
        .get_workspace(access(), WorkspaceId(5))
        .expect("visible workspace");
    assert_eq!(workspace.objects, [ObjectId(10)]);
    assert_eq!(
        workspace.sessions,
        [WorkspaceSession {
            app_id: AppId(7),
            session_id: AppSessionId(70)
        }]
    );
    let grouped = filtered.search(access(), &SearchQuery::default()).unwrap();
    assert_eq!(grouped.workspace_groups.len(), 2);
    assert_eq!(grouped.workspace_groups[0].workspace_id, WorkspaceId(4));
    assert_eq!(grouped.workspace_groups[0].object_ids, [ObjectId(10)]);
    assert_eq!(grouped.workspace_groups[1].workspace_id, WorkspaceId(5));
    assert_eq!(grouped.workspace_groups[1].object_ids, [ObjectId(10)]);

    let scoped = SearchQuery {
        workspace: Some(WorkspaceId(5)),
        text: Some("file".into()),
        ..SearchQuery::default()
    };
    let scoped = filtered.search(access(), &scoped).unwrap();
    assert_eq!(result_ids(&scoped), [ObjectId(10)]);
    assert_eq!(scoped.workspace_groups.len(), 1);
    assert_eq!(scoped.workspace_groups[0].workspace_id, WorkspaceId(5));
    assert_eq!(
        scoped.workspaces.len(),
        0,
        "Workspace title does not contain file"
    );
}

#[test]
fn workspace_membership_mutations_are_idempotent_and_delete_cleans_tombstones() {
    let mut service = service();
    service.upsert_record(public_record(1, "member")).unwrap();
    service
        .upsert_record(public_record(2, "second member"))
        .unwrap();
    service
        .upsert_workspace(public_workspace(4, "Group"))
        .unwrap();
    assert_eq!(
        service.add_workspace_object(WorkspaceId(4), ObjectId(1)),
        Ok(true)
    );
    assert_eq!(
        service.add_workspace_object(WorkspaceId(4), ObjectId(1)),
        Ok(false)
    );
    assert_eq!(
        service.add_workspace_object(WorkspaceId(4), ObjectId(2)),
        Ok(true)
    );
    assert_eq!(
        service.remove_workspace_object(WorkspaceId(4), ObjectId(1)),
        Ok(true)
    );
    assert_eq!(
        service.remove_workspace_object(WorkspaceId(4), ObjectId(1)),
        Ok(false)
    );
    service
        .add_workspace_object(WorkspaceId(4), ObjectId(1))
        .unwrap();
    service.remove_record(ObjectId(1), 100).unwrap();
    assert_eq!(
        service
            .get_workspace(access(), WorkspaceId(4))
            .unwrap()
            .objects,
        [ObjectId(2)]
    );
    assert_eq!(service.remove_workspace(WorkspaceId(4)), Ok(true));
    assert_eq!(service.remove_workspace(WorkspaceId(4)), Ok(false));
    assert_eq!(
        service
            .get_object(access(), ObjectId(2))
            .map(|record| record.object_id),
        Some(ObjectId(2))
    );
    let remaining = service.search(access(), &SearchQuery::default()).unwrap();
    assert_eq!(result_ids(&remaining), [ObjectId(2)]);
    assert!(remaining.workspace_groups.is_empty());
}

#[test]
fn exact_prefix_substring_and_utf8_title_search_have_stable_order_and_rationale() {
    let mut service = service();
    let mut records = vec![
        public_record(20, "Budget"),
        public_record(3, "Budget final"),
        public_record(2, "Annual Budget"),
        public_record(10, "Budget"),
        public_record(30, "議事録 2026"),
    ];
    for record in &mut records {
        record.modified_at = Some(50);
    }
    for record in records {
        service.upsert_record(record).unwrap();
    }
    let exact = service
        .search(
            access(),
            &SearchQuery {
                text: Some("budget".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        result_ids(&exact),
        [ObjectId(10), ObjectId(20), ObjectId(3), ObjectId(2)]
    );
    assert!(exact.objects[0]
        .rationale
        .contains(&SearchMatch::TitleExact));
    assert!(exact.objects[2]
        .rationale
        .contains(&SearchMatch::TitlePrefix));
    assert!(exact.objects[3]
        .rationale
        .contains(&SearchMatch::TitleSubstring));

    let japanese = service
        .search(
            access(),
            &SearchQuery {
                text: Some("議事録".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(result_ids(&japanese), [ObjectId(30)]);
    assert!(japanese.objects[0]
        .rationale
        .contains(&SearchMatch::TitlePrefix));
    let substring = service
        .search(
            access(),
            &SearchQuery {
                text: Some("事録 20".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(result_ids(&substring), [ObjectId(30)]);
    assert!(substring.objects[0]
        .rationale
        .contains(&SearchMatch::TitleSubstring));
}

#[test]
fn metadata_filters_are_conjunctive_and_report_the_reason() {
    let mut service = service();
    let mut invoice = public_record(1, "Invoice April.pdf");
    invoice.source_app = Some(AppId(7));
    invoice.tags = vec!["finance".into(), "approved".into()];
    invoice
        .attributes
        .insert("department".into(), "research".into());
    service.upsert_record(invoice).unwrap();
    let mut other_kind = public_record(2, "Different title");
    other_kind.kind = ObjectKind::ApplicationData;
    other_kind.source_app = Some(AppId(7));
    service.upsert_record(other_kind).unwrap();
    let mut other_source = public_record(3, "Invoice old");
    other_source.source_app = Some(AppId(8));
    service.upsert_record(other_source).unwrap();

    let query = SearchQuery {
        text: Some("invoice".into()),
        kind: Some(ObjectKind::File),
        source_app: Some(AppId(7)),
        tags_any: vec!["finance".into()],
        attributes_all: vec![AttributeMatch {
            key: "Department".into(),
            value: "Research".into(),
        }],
        ..SearchQuery::default()
    };
    let result = service.search(access(), &query).unwrap();
    assert_eq!(result_ids(&result), [ObjectId(1)]);
    assert!(result.objects[0].rationale.contains(&SearchMatch::Kind));
    assert!(result.objects[0]
        .rationale
        .contains(&SearchMatch::SourceApplication));
    assert!(result.objects[0]
        .rationale
        .contains(&SearchMatch::Tag("finance".into())));
    assert!(result.objects[0]
        .rationale
        .contains(&SearchMatch::Attribute("Department".into())));

    let nonmatching = SearchQuery {
        text: Some("not present".into()),
        kind: Some(ObjectKind::File),
        source_app: Some(AppId(7)),
        ..SearchQuery::default()
    };
    assert!(service
        .search(access(), &nonmatching)
        .unwrap()
        .objects
        .is_empty());
}

#[test]
fn signed_timestamp_extremes_remain_distinct_from_missing_after_reopen() {
    let backend = MemoryBackend::default();
    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    for (id, time) in [
        (1, None),
        (2, Some(i64::MIN)),
        (3, Some(i64::MAX)),
        (4, Some(0)),
    ] {
        let mut record = public_record(id, "timestamp");
        record.modified_at = time;
        service.upsert_record(record).unwrap();
    }
    drop(service);
    let service = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    let mut query = SearchQuery {
        sort: SearchSort::ModifiedNewest,
        ..SearchQuery::default()
    };
    assert_eq!(
        result_ids(&service.search(access(), &query).unwrap()),
        [ObjectId(3), ObjectId(4), ObjectId(2), ObjectId(1)]
    );
    for (time, id) in [(i64::MIN, 2), (0, 4), (i64::MAX, 3)] {
        query.modified = Some(SearchTimeRange::new(Some(time), Some(time)));
        assert_eq!(
            result_ids(&service.search(access(), &query).unwrap()),
            [ObjectId(id)]
        );
    }
}

#[test]
fn time_ranges_are_inclusive_and_missing_times_do_not_match() {
    let mut service = service();
    let mut boundary = public_record(1, "created boundary");
    boundary.created_at = Some(100);
    boundary.modified_at = Some(300);
    boundary.observed_at = Some(500);
    service.upsert_record(boundary).unwrap();
    let mut recent = public_record(2, "recent");
    recent.created_at = Some(101);
    recent.modified_at = Some(400);
    recent.observed_at = Some(600);
    service.upsert_record(recent).unwrap();
    service
        .upsert_record(public_record(3, "timestamp missing"))
        .unwrap();

    let created = SearchQuery {
        created: Some(SearchTimeRange::new(Some(100), Some(100))),
        ..SearchQuery::default()
    };
    assert_eq!(
        result_ids(&service.search(access(), &created).unwrap()),
        [ObjectId(1)]
    );
    let observed = SearchQuery {
        observed: Some(SearchTimeRange::new(Some(500), Some(600))),
        ..SearchQuery::default()
    };
    assert_eq!(
        result_ids(&service.search(access(), &observed).unwrap()),
        [ObjectId(2), ObjectId(1)]
    );
    let recent = SearchQuery {
        sort: SearchSort::ModifiedNewest,
        ..SearchQuery::default()
    };
    assert_eq!(
        result_ids(&service.search(access(), &recent).unwrap()),
        [ObjectId(2), ObjectId(1), ObjectId(3)]
    );
    let invalid = SearchQuery {
        modified: Some(SearchTimeRange::new(Some(5), Some(4))),
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &invalid),
        Err(SearchError::InvalidModel(
            crate::ModelError::InvalidTimeRange
        ))
    );
}

#[test]
fn basic_lexical_search_works_when_the_semantic_provider_is_disabled() {
    let mut service = service();
    let mut record = public_record(1, "Quarterly search report");
    record.created_at = Some(150);
    service.upsert_record(record).unwrap();

    let provider = DisabledEmbeddingProvider;
    let index = FixtureVectorIndex::default();
    assert_eq!(
        service.semantic_search(access(), "quarterly", &provider, &index, 10),
        Err(SemanticError::ProviderUnavailable)
    );

    let query = SearchQuery {
        text: Some("quarter".into()),
        created: Some(SearchTimeRange::new(Some(100), Some(200))),
        ..SearchQuery::default()
    };
    let response = service.search(access(), &query).unwrap();
    assert_eq!(result_ids(&response), [ObjectId(1)]);
    assert!(response.objects[0]
        .rationale
        .contains(&SearchMatch::TitlePrefix));
    assert!(response.objects[0]
        .rationale
        .contains(&SearchMatch::CreatedTime));
}

#[test]
fn workspace_title_search_grouping_and_modified_order_are_deterministic() {
    let mut service = service();
    service
        .upsert_record(public_record(6, "Workspace file"))
        .unwrap();
    let mut old = public_workspace(9, "Project Atlas");
    old.owner_app = Some(AppId(7));
    old.modified_at = Some(20);
    old.objects = vec![ObjectId(6)];
    service.upsert_workspace(old).unwrap();
    let mut latest = public_workspace(3, "Project Atlas Notes");
    latest.owner_app = Some(AppId(8));
    latest.modified_at = Some(30);
    latest.objects = vec![ObjectId(6)];
    service.upsert_workspace(latest).unwrap();

    let by_title = service
        .search(
            access(),
            &SearchQuery {
                text: Some("Project Atlas".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        by_title
            .workspaces
            .iter()
            .map(|hit| hit.workspace_id)
            .collect::<Vec<_>>(),
        [WorkspaceId(9), WorkspaceId(3)]
    );
    let by_owner = service
        .search(
            access(),
            &SearchQuery {
                text: Some("Project".into()),
                source_app: Some(AppId(7)),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        by_owner
            .workspaces
            .iter()
            .map(|hit| hit.workspace_id)
            .collect::<Vec<_>>(),
        [WorkspaceId(9)]
    );
    assert!(by_owner.workspaces[0]
        .rationale
        .contains(&SearchMatch::SourceApplication));
    let recent = service
        .search(
            access(),
            &SearchQuery {
                text: Some("Project".into()),
                sort: SearchSort::ModifiedNewest,
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        recent
            .workspaces
            .iter()
            .map(|hit| hit.workspace_id)
            .collect::<Vec<_>>(),
        [WorkspaceId(3), WorkspaceId(9)]
    );
    let groups = service
        .search(
            access(),
            &SearchQuery {
                text: Some("Workspace file".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        groups
            .workspace_groups
            .iter()
            .map(|group| group.workspace_id)
            .collect::<Vec<_>>(),
        [WorkspaceId(3), WorkspaceId(9)]
    );
    assert_eq!(groups.workspace_groups[0].object_ids, [ObjectId(6)]);
}

#[test]
fn title_sort_projects_visible_limited_results_into_workspace_groups() {
    let mut service = service();
    for (id, title) in [(1, "zulu"), (2, "bravo"), (3, "BRAVO"), (4, "alpha")] {
        service.upsert_record(public_record(id, title)).unwrap();
    }
    let mut hidden = public_record(5, "aardvark");
    hidden.visibility = VisibilityScope::Private;
    service.upsert_record(hidden).unwrap();

    let mut all = public_workspace(20, "archive");
    all.objects = (1..=5).map(ObjectId).collect();
    service.upsert_workspace(all).unwrap();
    let mut subset = public_workspace(30, "ARCHIVE");
    subset.objects = vec![ObjectId(1), ObjectId(2), ObjectId(4), ObjectId(5)];
    service.upsert_workspace(subset).unwrap();
    let mut excluded = public_workspace(10, "Zulu");
    excluded.objects = vec![ObjectId(1), ObjectId(5)];
    service.upsert_workspace(excluded).unwrap();

    let response = service
        .search(
            access(),
            &SearchQuery {
                sort: SearchSort::TitleAscending,
                limit: 3,
                ..SearchQuery::default()
            },
        )
        .unwrap();
    // The private entry must not consume a slot. Equal folded titles use ID order.
    let expected = [ObjectId(4), ObjectId(2), ObjectId(3)];
    assert_eq!(result_ids(&response), expected);
    assert_eq!(
        response
            .workspaces
            .iter()
            .map(|hit| hit.workspace_id)
            .collect::<Vec<_>>(),
        [WorkspaceId(20), WorkspaceId(30), WorkspaceId(10)]
    );
    // Workspace 10 matches as a title, but neither of its members made the cut.
    assert_eq!(response.workspace_groups.len(), 2);
    assert_eq!(response.workspace_groups[0].workspace_id, WorkspaceId(20));
    assert_eq!(response.workspace_groups[0].object_ids, expected);
    assert_eq!(response.workspace_groups[1].workspace_id, WorkspaceId(30));
    assert_eq!(response.workspace_groups[1].object_ids, expected[..2]);
}

#[test]
fn denied_metadata_ids_counts_groups_rationales_and_relations_are_hidden() {
    let backend = MemoryBackend::default();
    let mut writer = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    writer
        .upsert_record(public_record(1, "visible file"))
        .unwrap();
    let mut hidden = public_record(2, "secret plan");
    hidden.tags = vec!["secret-tag".into()];
    hidden
        .attributes
        .insert("classification".into(), "private words".into());
    writer.upsert_record(hidden).unwrap();
    let mut workspace = public_workspace(7, "shared workspace");
    workspace.objects = vec![ObjectId(1), ObjectId(2)];
    workspace.sessions = vec![
        WorkspaceSession {
            app_id: AppId(7),
            session_id: AppSessionId(70),
        },
        WorkspaceSession {
            app_id: AppId(8),
            session_id: AppSessionId(80),
        },
    ];
    writer.upsert_workspace(workspace).unwrap();
    let mut hidden_workspace = public_workspace(8, "secret workspace");
    hidden_workspace.objects = vec![ObjectId(2)];
    writer.upsert_workspace(hidden_workspace).unwrap();
    writer
        .add_relation(Relation {
            source: ObjectId(1),
            kind: RelationKind::References,
            target: ObjectId(2),
            provenance: RelationProvenance::AiSuggestion,
        })
        .unwrap();

    let visibility = FixtureVisibility {
        denied_objects: [ObjectId(2)].into_iter().collect(),
        denied_workspaces: [WorkspaceId(8)].into_iter().collect(),
    };
    let service = SearchService::open(backend, visibility).unwrap();
    assert_eq!(
        service.get_object(access(), ObjectId(2)),
        service.get_object(access(), ObjectId(999))
    );
    let hidden_text = service
        .search(
            access(),
            &SearchQuery {
                text: Some("secret plan".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert!(hidden_text.objects.is_empty());
    assert!(hidden_text.workspaces.is_empty());
    let hidden_tag = service
        .search(
            access(),
            &SearchQuery {
                tags_any: vec!["secret-tag".into()],
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert!(hidden_tag.objects.is_empty());
    let all_visible = service.search(access(), &SearchQuery::default()).unwrap();
    assert_eq!(result_ids(&all_visible), [ObjectId(1)]);
    assert_eq!(all_visible.workspace_groups.len(), 1);
    assert_eq!(all_visible.workspace_groups[0].workspace_id, WorkspaceId(7));
    assert_eq!(all_visible.workspace_groups[0].object_ids, [ObjectId(1)]);
    assert!(!all_visible
        .workspaces
        .iter()
        .any(|hit| hit.workspace_id == WorkspaceId(8)));
    let returned_workspace = service.get_workspace(access(), WorkspaceId(7)).unwrap();
    assert_eq!(returned_workspace.objects, [ObjectId(1)]);
    assert_eq!(
        returned_workspace.sessions,
        [WorkspaceSession {
            app_id: AppId(7),
            session_id: AppSessionId(70)
        }]
    );

    let by_hidden_workspace = SearchQuery {
        workspace: Some(WorkspaceId(8)),
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &by_hidden_workspace).unwrap(),
        Default::default()
    );
    assert_eq!(
        service
            .related_objects(access(), ObjectId(1), RelationDirection::Either, 2, 10)
            .unwrap(),
        []
    );
    let by_hidden_relation = SearchQuery {
        related_to: Some(ObjectId(2)),
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &by_hidden_relation).unwrap(),
        Default::default()
    );
}

#[test]
fn relation_traversal_never_uses_a_hidden_object_as_a_bridge() {
    let mut service = service();
    for id in 1..=5 {
        let mut record = public_record(id, &format!("object {id}"));
        if id == 2 {
            record.source_app = Some(AppId(7));
            record.visibility = VisibilityScope::SourceApplication;
        }
        service.upsert_record(record).unwrap();
    }
    // Both leaves are public. Only the source app can follow 1 -> 2 -> 4.
    for (source, target) in [(1, 2), (2, 4), (1, 3), (3, 5)] {
        service
            .add_relation(Relation {
                source: ObjectId(source),
                target: ObjectId(target),
                kind: RelationKind::References,
                provenance: RelationProvenance::Application,
            })
            .unwrap();
    }
    let traverse = |caller, start, limit| {
        service
            .related_objects(
                caller,
                ObjectId(start),
                RelationDirection::Outgoing,
                2,
                limit,
            )
            .unwrap()
    };
    assert_eq!(
        traverse(access(), 1, 4),
        [ObjectId(2), ObjectId(3), ObjectId(4), ObjectId(5)]
    );
    let anonymous = AccessContext::anonymous();
    assert!(service.get_object(anonymous, ObjectId(4)).is_some());
    assert!(traverse(anonymous, 2, 4).is_empty());
    assert_eq!(traverse(anonymous, 1, 4), [ObjectId(3), ObjectId(5)]);

    // A hidden first neighbor must not consume the only result slot.
    assert_eq!(traverse(access(), 1, 1), [ObjectId(2)]);
    assert_eq!(traverse(anonymous, 1, 1), [ObjectId(3)]);
}

#[test]
fn ai_relation_provenance_survives_storage_and_match_rationale() {
    let mut service = service();
    service.upsert_record(public_record(1, "origin")).unwrap();
    service
        .upsert_record(public_record(2, "suggested result"))
        .unwrap();
    service
        .add_relation(Relation {
            source: ObjectId(1),
            kind: RelationKind::RelatedTo,
            target: ObjectId(2),
            provenance: RelationProvenance::AiSuggestion,
        })
        .unwrap();
    let result = service
        .search(
            access(),
            &SearchQuery {
                related_to: Some(ObjectId(1)),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(result_ids(&result), [ObjectId(2)]);
    assert!(result.objects[0]
        .rationale
        .contains(&SearchMatch::Relation {
            kind: RelationKind::RelatedTo,
            provenance: RelationProvenance::AiSuggestion,
        }));
}

#[test]
fn relation_search_keeps_only_the_requested_direction_and_its_provenance() {
    let mut service = service();
    for id in 1..=3 {
        service.upsert_record(public_record(id, "object")).unwrap();
    }
    let mut link = |source, target, kind, provenance| {
        service
            .add_relation(Relation {
                source: ObjectId(source),
                target: ObjectId(target),
                kind,
                provenance,
            })
            .unwrap();
        SearchMatch::Relation { kind, provenance }
    };
    let user = link(1, 2, RelationKind::References, RelationProvenance::User);
    let suggestion = link(
        2,
        1,
        RelationKind::RelatedTo,
        RelationProvenance::AiSuggestion,
    );
    let app = link(
        3,
        1,
        RelationKind::References,
        RelationProvenance::Application,
    );

    let search = |relation_direction| {
        service
            .search(
                access(),
                &SearchQuery {
                    related_to: Some(ObjectId(1)),
                    relation_direction,
                    sort: SearchSort::ObjectIdAscending,
                    ..SearchQuery::default()
                },
            )
            .unwrap()
    };
    let outgoing = search(RelationDirection::Outgoing);
    assert_eq!(result_ids(&outgoing), [ObjectId(2)]);
    assert_eq!(outgoing.objects[0].rationale, core::slice::from_ref(&user));

    let incoming = search(RelationDirection::Incoming);
    assert_eq!(result_ids(&incoming), [ObjectId(2), ObjectId(3)]);
    assert_eq!(
        incoming.objects[0].rationale,
        core::slice::from_ref(&suggestion)
    );
    assert_eq!(incoming.objects[1].rationale, core::slice::from_ref(&app));

    let either = search(RelationDirection::Either);
    assert_eq!(result_ids(&either), [ObjectId(2), ObjectId(3)]);
    let reasons = &either.objects[0].rationale;
    assert_eq!(reasons.len(), 2);
    assert!(reasons.contains(&user));
    assert!(reasons.contains(&suggestion));
    assert_eq!(either.objects[1].rationale, [app]);
}

#[test]
fn deny_all_filter_is_safe_and_query_bounds_are_validated() {
    let mut service = SearchService::open(MemoryBackend::default(), DenyAllVisibility).unwrap();
    service
        .upsert_record(public_record(1, "public but gated"))
        .unwrap();
    service
        .upsert_workspace(public_workspace(1, "workspace gated"))
        .unwrap();
    assert_eq!(
        service
            .search(AccessContext::anonymous(), &SearchQuery::default())
            .unwrap(),
        Default::default()
    );
    assert_eq!(service.get_object(access(), ObjectId(1)), None);
    assert_eq!(
        service.search(
            access(),
            &SearchQuery {
                limit: crate::MAX_SEARCH_RESULTS + 1,
                ..SearchQuery::default()
            }
        ),
        Err(SearchError::InvalidModel(
            crate::ModelError::SearchLimitExceeded
        ))
    );
}

#[test]
fn query_tag_and_attribute_filters_enforce_model_limits() {
    let service = service();

    let too_many_tags = SearchQuery {
        tags_any: vec!["tag".into(); MAX_TAGS + 1],
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &too_many_tags),
        Err(SearchError::InvalidModel(crate::ModelError::TooManyTags))
    );

    let long_tag = SearchQuery {
        tags_any: vec!["t".repeat(MAX_TAG_BYTES + 1)],
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &long_tag),
        Err(SearchError::InvalidModel(crate::ModelError::TagTooLong))
    );

    let too_many_attributes = SearchQuery {
        attributes_all: vec![
            AttributeMatch {
                key: "key".into(),
                value: "value".into(),
            };
            MAX_ATTRIBUTES + 1
        ],
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &too_many_attributes),
        Err(SearchError::InvalidModel(
            crate::ModelError::TooManyAttributes
        ))
    );

    let long_attribute_key = SearchQuery {
        attributes_all: vec![AttributeMatch {
            key: "k".repeat(MAX_ATTRIBUTE_BYTES + 1),
            value: "value".into(),
        }],
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &long_attribute_key),
        Err(SearchError::InvalidModel(
            crate::ModelError::AttributeTooLong
        ))
    );

    let long_attribute_value = SearchQuery {
        attributes_all: vec![AttributeMatch {
            key: "key".into(),
            value: "v".repeat(MAX_ATTRIBUTE_BYTES + 1),
        }],
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &long_attribute_value),
        Err(SearchError::InvalidModel(
            crate::ModelError::AttributeTooLong
        ))
    );

    let tag_boundaries = SearchQuery {
        tags_any: vec!["t".repeat(MAX_TAG_BYTES); MAX_TAGS],
        ..SearchQuery::default()
    };
    assert!(service.search(access(), &tag_boundaries).is_ok());

    let attribute_boundaries = SearchQuery {
        attributes_all: vec![
            AttributeMatch {
                key: "k".repeat(MAX_ATTRIBUTE_BYTES),
                value: "v".repeat(MAX_ATTRIBUTE_BYTES),
            };
            MAX_ATTRIBUTES
        ],
        ..SearchQuery::default()
    };
    assert!(service.search(access(), &attribute_boundaries).is_ok());
}

#[test]
fn files_pages_and_workspace_producer_fixtures_index_and_search() {
    let files = FilesProducerAdapter
        .to_record(ProducerObject {
            object_id: ObjectId(100),
            title: "Quarterly report.pdf".into(),
            location: Some("vfs://documents/report.pdf".into()),
            source_app: Some(AppId(7)),
            source_session: Some(AppSessionId(70)),
            created_at: Some(10),
            modified_at: Some(20),
            observed_at: Some(30),
            tags: vec!["finance".into()],
            attributes: BTreeMap::new(),
            visibility: VisibilityScope::Public,
        })
        .unwrap();
    let page = PageProducerAdapter
        .to_record(ProducerObject {
            object_id: ObjectId(101),
            title: "Nagi Browser Project".into(),
            location: Some("page://history/77".into()),
            source_app: Some(AppId(9)),
            source_session: Some(AppSessionId(90)),
            created_at: Some(5),
            modified_at: Some(40),
            observed_at: Some(41),
            tags: vec!["browser".into()],
            attributes: BTreeMap::new(),
            visibility: VisibilityScope::Public,
        })
        .unwrap();
    let mut workspace = WorkspaceProducerAdapter
        .create(
            WorkspaceId(77),
            "Nagi Project",
            Some(AppId(7)),
            VisibilityScope::Public,
        )
        .unwrap();
    workspace.sessions.push(WorkspaceSession {
        app_id: AppId(7),
        session_id: AppSessionId(70),
    });
    workspace.objects = vec![files.object_id, page.object_id];

    let mut service = service();
    service.upsert_record(files).unwrap();
    service.upsert_record(page).unwrap();
    service.upsert_workspace(workspace).unwrap();
    assert_eq!(
        result_ids(
            &service
                .search(
                    access(),
                    &SearchQuery {
                        text: Some("report".into()),
                        ..SearchQuery::default()
                    }
                )
                .unwrap()
        ),
        [ObjectId(100)]
    );
    assert_eq!(
        result_ids(
            &service
                .search(
                    access(),
                    &SearchQuery {
                        kind: Some(ObjectKind::Page),
                        tags_any: vec!["browser".into()],
                        ..SearchQuery::default()
                    }
                )
                .unwrap()
        ),
        [ObjectId(101)]
    );
    let workspace_search = service
        .search(
            access(),
            &SearchQuery {
                text: Some("Nagi Project".into()),
                ..SearchQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        workspace_search
            .workspaces
            .iter()
            .map(|hit| hit.workspace_id)
            .collect::<Vec<_>>(),
        [WorkspaceId(77)]
    );
    let all_results = service.search(access(), &SearchQuery::default()).unwrap();
    assert_eq!(
        all_results.workspace_groups[0].object_ids,
        [ObjectId(101), ObjectId(100)]
    );
}

#[test]
fn empty_reindex_removes_only_the_target_chunks_after_a_durable_retry() {
    let mut service = service();
    let target = public_record(1, "Draft");
    service.upsert_record(target.clone()).unwrap();
    service.upsert_record(public_record(2, "Other")).unwrap();
    let backend = MemoryBackend::default();
    let reopen = || crate::PersistentVectorIndex::open(backend.clone()).unwrap();
    let mut index = reopen();
    let provider = FixedEmbeddingProvider;
    let text = "x".repeat(crate::DEFAULT_SEMANTIC_CHUNK_BYTES + 1);
    assert_eq!(
        service.index_semantic_text(access(), target.object_id, &text, &provider, &mut index),
        Ok(2)
    );
    assert_eq!(
        service.index_semantic_text(access(), ObjectId(2), "other", &provider, &mut index),
        Ok(1)
    );
    let hits = |index: &crate::PersistentVectorIndex<MemoryBackend>| {
        service
            .semantic_search(access(), "query", &provider, index, 2)
            .unwrap()
    };
    let before = hits(&index);
    assert_eq!(before.len(), 2);
    assert_eq!(before[0].record.object_id, target.object_id);
    assert_eq!(before[1].record.object_id, ObjectId(2));

    backend.0.lock().unwrap().fail_writes = true;
    assert_eq!(
        service.index_semantic_text(access(), target.object_id, "", &provider, &mut index),
        Err(SemanticError::IndexUnavailable)
    );
    assert_eq!(hits(&index), before);
    assert_eq!(hits(&reopen()), before);

    backend.0.lock().unwrap().fail_writes = false;
    assert_eq!(
        service.index_semantic_text(access(), target.object_id, "", &provider, &mut index),
        Ok(0)
    );
    assert_eq!(hits(&index), before[1..]);
    assert_eq!(hits(&reopen()), before[1..]);
    assert_eq!(service.get_object(access(), target.object_id), Some(target));
}

#[test]
fn producer_key_restores_its_object_id_after_tombstone_and_reopen() {
    const PRODUCER: &str = "org.nagi.albert.history";
    const KEY: &str = "profile-77:visit-12";
    let source_app = AppId(90);
    let source_session = AppSessionId(77);
    let backend = MemoryBackend::default();
    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();

    let mut attributes = BTreeMap::new();
    attributes.insert(
        crate::adapters::PRODUCER_ID_ATTRIBUTE.into(),
        PRODUCER.into(),
    );
    attributes.insert(crate::adapters::PRODUCER_KEY_ATTRIBUTE.into(), KEY.into());
    let record = PageProducerAdapter
        .to_record(ProducerObject {
            object_id: ObjectId(300),
            title: "Example Domain".into(),
            location: Some("https://example.com/".into()),
            source_app: Some(source_app),
            source_session: Some(source_session),
            created_at: None,
            modified_at: None,
            observed_at: None,
            tags: Vec::new(),
            attributes,
            visibility: VisibilityScope::Public,
        })
        .unwrap();
    service.upsert_record(record.clone()).unwrap();
    assert_eq!(
        service.producer_object_id(PRODUCER, KEY, source_app, source_session),
        Some(ObjectId(300))
    );
    assert_eq!(service.next_object_id(), Some(ObjectId(301)));
    service.remove_record(ObjectId(300), 0).unwrap();
    drop(service);

    let mut service = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    assert_eq!(
        service.producer_object_id(PRODUCER, KEY, source_app, source_session),
        Some(ObjectId(300)),
        "tombstones retain the source-key mapping across store reopen"
    );
    assert_eq!(service.next_object_id(), Some(ObjectId(301)));
    assert!(service
        .get_object(
            AccessContext::for_application(source_app, source_session),
            ObjectId(300)
        )
        .is_none());

    service.upsert_record(record).unwrap();
    assert_eq!(
        service.producer_object_id(PRODUCER, KEY, source_app, source_session),
        Some(ObjectId(300))
    );
    assert_eq!(
        result_ids(
            &service
                .search(
                    AccessContext::for_application(source_app, source_session),
                    &SearchQuery {
                        text: Some("Example Domain".into()),
                        kind: Some(ObjectKind::Page),
                        ..SearchQuery::default()
                    }
                )
                .unwrap()
        ),
        [ObjectId(300)]
    );
}

#[test]
fn object_id_exhaustion_survives_deletion_and_reopen_without_blocking_updates() {
    let backend = MemoryBackend::default();
    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    let existing = ObjectId(u64::MAX - 1);
    service
        .upsert_record(public_record(existing.0, "Draft"))
        .unwrap();
    let last = service.next_object_id().unwrap();
    assert_eq!(last, ObjectId(u64::MAX));
    service
        .upsert_record(public_record(last.0, "Last"))
        .unwrap();
    assert_eq!(service.next_object_id(), None);

    assert!(service.remove_record(last, 10).unwrap());
    assert_eq!(service.next_object_id(), None);
    drop(service);

    let mut service = SearchService::open(backend.clone(), FixtureVisibility::default()).unwrap();
    assert_eq!(service.get_object(access(), last), None);
    assert_eq!(service.next_object_id(), None);
    assert_eq!(
        service.get_object(access(), existing),
        Some(public_record(existing.0, "Draft"))
    );
    let updated = public_record(existing.0, "Final");
    service.upsert_record(updated.clone()).unwrap();
    drop(service);

    let service = SearchService::open(backend, FixtureVisibility::default()).unwrap();
    assert_eq!(service.get_object(access(), existing), Some(updated));
    assert_eq!(service.get_object(access(), last), None);
    assert_eq!(service.next_object_id(), None);
}

#[test]
fn m19_acceptance_indexes_filters_restarts_and_researches_stable_objects() {
    let path = host_test_path();
    let file_id = ObjectId(0x1901);
    let page_id = ObjectId(0x1902);
    let hidden_id = ObjectId(0x1903);
    let workspace_id = WorkspaceId(0x1910);
    let capped_query = SearchQuery {
        text: Some("Quarterly budget".into()),
        modified: Some(SearchTimeRange::new(Some(170), Some(170))),
        sort: SearchSort::TitleAscending,
        limit: 1,
        ..SearchQuery::default()
    };

    {
        let mut service =
            SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
                .expect("create acceptance store");

        let mut file = FilesProducerAdapter
            .to_record(ProducerObject {
                object_id: file_id,
                title: "Quarterly budget draft.pdf".into(),
                location: Some("vfs://documents/budget-draft.pdf".into()),
                source_app: Some(AppId(7)),
                source_session: Some(AppSessionId(70)),
                created_at: Some(100),
                modified_at: Some(150),
                observed_at: Some(160),
                tags: vec!["finance".into()],
                attributes: BTreeMap::new(),
                visibility: VisibilityScope::Public,
            })
            .expect("map file producer record");
        file.attributes.insert("format".into(), "pdf".into());
        service.upsert_record(file).expect("index file");

        let page = PageProducerAdapter
            .to_record(ProducerObject {
                object_id: page_id,
                title: "Quarterly budget review".into(),
                location: Some("page://history/review".into()),
                source_app: Some(AppId(9)),
                source_session: Some(AppSessionId(90)),
                created_at: Some(90),
                modified_at: Some(170),
                observed_at: Some(175),
                tags: vec!["review".into()],
                attributes: BTreeMap::new(),
                visibility: VisibilityScope::Public,
            })
            .expect("map page producer record");
        service.upsert_record(page).expect("index page");

        let mut hidden = public_record(hidden_id.0, "Quarterly budget restricted");
        hidden.visibility = VisibilityScope::SourceApplication;
        hidden.source_app = access().app_id;
        hidden.modified_at = Some(170);
        service
            .upsert_record(hidden)
            .expect("index restricted record");

        let mut workspace = WorkspaceProducerAdapter
            .create(
                workspace_id,
                "Quarterly budget workspace",
                Some(AppId(7)),
                VisibilityScope::Public,
            )
            .expect("create workspace");
        workspace.objects = vec![file_id, page_id, hidden_id];
        workspace.sessions.push(WorkspaceSession {
            app_id: AppId(7),
            session_id: AppSessionId(70),
        });
        service
            .upsert_workspace(workspace)
            .expect("persist workspace");

        let initial = service
            .search(
                access(),
                &SearchQuery {
                    text: Some("budget".into()),
                    ..SearchQuery::default()
                },
            )
            .expect("search indexed data");
        assert_eq!(result_ids(&initial), [page_id, hidden_id, file_id]);
        let capped = service.search(access(), &capped_query).unwrap();
        assert_eq!(result_ids(&capped), [hidden_id]);
    }

    {
        let service =
            SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
                .expect("restart with the original visibility policy");
        let owning_app = service.search(access(), &capped_query).unwrap();
        assert_eq!(result_ids(&owning_app), [hidden_id]);

        let page_observed = SearchQuery {
            text: Some("Quarterly budget".into()),
            observed: Some(SearchTimeRange::new(None, Some(175))),
            created: Some(SearchTimeRange::new(Some(90), None)),
            ..SearchQuery::default()
        };
        let observed = service.search(access(), &page_observed).unwrap();
        assert_eq!(result_ids(&observed), [page_id, file_id]);
        assert!(observed.objects.iter().all(|hit| {
            hit.rationale.contains(&SearchMatch::ObservedTime)
                && hit.rationale.contains(&SearchMatch::CreatedTime)
        }));

        let other_app = AccessContext::for_application(AppId(8), AppSessionId(80));
        let visible = service.search(other_app, &capped_query).unwrap();
        assert_eq!(result_ids(&visible), [page_id]);
        assert!(service.get_object(other_app, hidden_id).is_none());

        let observed_mismatch = SearchQuery {
            observed: Some(SearchTimeRange::new(Some(176), None)),
            ..page_observed
        };
        assert_eq!(
            service.search(other_app, &observed_mismatch).unwrap(),
            crate::SearchResponse::default()
        );
    }

    let filtered = FixtureVisibility {
        denied_objects: [hidden_id].into_iter().collect(),
        ..FixtureVisibility::default()
    };
    {
        let service = SearchService::open(HostFileBackend::new(&path), filtered.clone())
            .expect("restart with caller visibility policy");
        let query = service
            .search(
                access(),
                &SearchQuery {
                    text: Some("budget".into()),
                    modified: Some(SearchTimeRange::new(Some(140), Some(180))),
                    ..SearchQuery::default()
                },
            )
            .expect("search after restart");
        assert_eq!(result_ids(&query), [page_id, file_id]);
        assert!(query
            .objects
            .iter()
            .all(|hit| !hit.record.title.contains("restricted")));

        let exact_at_boundary = |title: &str| {
            service
                .search(
                    access(),
                    &SearchQuery {
                        text: Some(title.into()),
                        modified: Some(SearchTimeRange::new(Some(170), Some(170))),
                        ..SearchQuery::default()
                    },
                )
                .expect("search an exact title at the persisted time boundary")
        };
        let visible = exact_at_boundary("Quarterly budget review");
        assert_eq!(result_ids(&visible), [page_id]);
        assert!(visible.objects[0]
            .rationale
            .contains(&SearchMatch::TitleExact));
        let hidden = exact_at_boundary("Quarterly budget restricted");
        assert_eq!(hidden, exact_at_boundary("Quarterly budget nonexistent"));
        assert_eq!(hidden, crate::SearchResponse::default());

        let capped = service.search(access(), &capped_query).unwrap();
        assert_eq!(result_ids(&capped), [page_id]);

        let metadata = service
            .search(
                access(),
                &SearchQuery {
                    tags_any: vec!["finance".into()],
                    attributes_all: vec![AttributeMatch {
                        key: "format".into(),
                        value: "pdf".into(),
                    }],
                    ..SearchQuery::default()
                },
            )
            .expect("search metadata after restart");
        assert_eq!(result_ids(&metadata), [file_id]);

        let grouped = service
            .search(access(), &SearchQuery::default())
            .expect("group visible objects");
        assert_eq!(grouped.workspace_groups.len(), 1);
        assert_eq!(grouped.workspace_groups[0].workspace_id, workspace_id);
        assert_eq!(grouped.workspace_groups[0].object_ids, [page_id, file_id]);
        assert!(service.get_object(access(), hidden_id).is_none());
    }

    {
        let mut service = SearchService::open(HostFileBackend::new(&path), filtered.clone())
            .expect("second restart");
        let mut renamed = public_record(file_id.0, "Quarterly budget final.pdf");
        renamed.location = Some("vfs://archive/budget-final.pdf".into());
        renamed.modified_at = Some(200);
        renamed.tags = vec!["finance".into()];
        renamed.attributes.insert("format".into(), "pdf".into());
        service
            .upsert_record(renamed)
            .expect("update same stable ID");
    }

    let mut service = SearchService::open(HostFileBackend::new(&path), filtered.clone())
        .expect("restart after stable-ID update");
    let final_query = SearchQuery {
        text: Some("final".into()),
        modified: Some(SearchTimeRange::new(Some(200), Some(200))),
        ..SearchQuery::default()
    };
    let workspace_query = SearchQuery {
        workspace: Some(workspace_id),
        ..final_query.clone()
    };
    let final_result = service
        .search(access(), &workspace_query)
        .expect("re-search the renamed file in the same workspace");
    assert_eq!(result_ids(&final_result), [file_id]);
    assert_eq!(final_result.objects[0].record.object_id, file_id);
    assert_eq!(
        final_result.objects[0].record.location.as_deref(),
        Some("vfs://archive/budget-final.pdf")
    );
    assert!(service
        .remove_workspace_object(workspace_id, file_id)
        .unwrap());
    drop(service);

    let service = SearchService::open(HostFileBackend::new(&path), filtered)
        .expect("restart after removing the file reference");
    assert_eq!(
        service.search(access(), &workspace_query).unwrap(),
        crate::SearchResponse::default()
    );
    let visible_file = service.search(access(), &final_query).unwrap();
    assert_eq!(result_ids(&visible_file), [file_id]);
    assert_eq!(
        visible_file.objects[0].record,
        final_result.objects[0].record
    );
    let workspace = service
        .get_workspace(access(), workspace_id)
        .expect("the workspace remains visible");
    assert_eq!(workspace.objects, [page_id]);
    drop(service);

    let mut service =
        SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
            .expect("reopen before deletion");
    assert!(service.remove_record(file_id, 201).unwrap());
    drop(service);
    let service = SearchService::open(HostFileBackend::new(&path), FixtureVisibility::default())
        .expect("reopen after deletion");
    let deleted_query = SearchQuery {
        text: Some("Quarterly budget final.pdf".into()),
        modified: Some(SearchTimeRange::new(Some(200), Some(200))),
        ..SearchQuery::default()
    };
    assert_eq!(
        service.search(access(), &deleted_query).unwrap(),
        crate::SearchResponse::default()
    );
    assert!(service.get_object(access(), file_id).is_none());
    std::fs::remove_file(&path).expect("remove acceptance snapshot");
}

#[test]
fn semantic_search_validates_only_visible_matches_before_grouping_by_object() {
    use crate::semantic::{MAX_SEMANTIC_CHUNKS_PER_OBJECT, MAX_SEMANTIC_SOURCE_BYTES};

    let mut service = service();
    service.upsert_record(public_record(1, "Visible")).unwrap();
    let mut hidden = public_record(2, "Hidden");
    hidden.visibility = VisibilityScope::Private;
    service.upsert_record(hidden).unwrap();
    let search = |entries, limit| {
        let index = FixtureVectorIndex {
            entries,
            ignore_allowlist: true,
            ..FixtureVectorIndex::default()
        };
        service.semantic_search(access(), "query", &FixedEmbeddingProvider, &index, limit)
    };
    let valid = VectorMatch {
        object_id: ObjectId(1),
        chunk_ordinal: MAX_SEMANTIC_CHUNKS_PER_OBJECT as u16 - 1,
        start_byte: MAX_SEMANTIC_SOURCE_BYTES as u32 - 1,
        end_byte: MAX_SEMANTIC_SOURCE_BYTES as u32,
        similarity: 1.0,
    };
    let expected = search(vec![valid], 1).unwrap();
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].record.object_id, valid.object_id);

    // Two visible matches exceed the limit even if they would collapse to one hit.
    assert_eq!(
        search(vec![valid, valid], 1),
        Err(SemanticError::InvalidIndexResult)
    );
    for invalid in [
        VectorMatch {
            similarity: f32::NAN,
            ..valid
        },
        VectorMatch {
            similarity: 1.1,
            ..valid
        },
        VectorMatch {
            similarity: -1.1,
            ..valid
        },
        VectorMatch {
            chunk_ordinal: valid.chunk_ordinal + 1,
            ..valid
        },
        VectorMatch {
            start_byte: valid.end_byte,
            ..valid
        },
        VectorMatch {
            end_byte: valid.end_byte + 1,
            ..valid
        },
    ] {
        // Allow two results so only the malformed field can reject this response.
        assert_eq!(
            search(vec![valid, invalid], 2),
            Err(SemanticError::InvalidIndexResult),
            "{invalid:?}"
        );
        let private = VectorMatch {
            object_id: ObjectId(2),
            ..invalid
        };
        assert_eq!(
            search(vec![valid, private], 1).unwrap(),
            expected,
            "{invalid:?}"
        );
    }
}

#[test]
fn semantic_search_passes_only_visible_ids_and_filters_untrusted_index_results() {
    let visible_id = ObjectId(0x2401);
    let hidden_id = ObjectId(0x2402);
    let mut service = service();
    service
        .upsert_record(public_record(visible_id.0, "Servo article"))
        .expect("visible metadata");
    let mut hidden = MetadataRecord::new(hidden_id, ObjectKind::File, "Private article");
    hidden.visibility = VisibilityScope::Private;
    service.upsert_record(hidden).expect("hidden metadata");

    let provider = FixedEmbeddingProvider;
    let mut index = FixtureVectorIndex {
        ignore_allowlist: true,
        ..FixtureVectorIndex::default()
    };
    assert_eq!(
        service
            .index_semantic_text(
                access(),
                visible_id,
                "Servo article content in Japanese and English.",
                &provider,
                &mut index,
            )
            .expect("index visible text"),
        1
    );
    assert_eq!(
        service.index_semantic_text(
            access(),
            hidden_id,
            "private content",
            &provider,
            &mut index,
        ),
        Err(SemanticError::ObjectNotVisible)
    );
    // Simulate a faulty/stale index implementation returning many hidden hits.
    // They must not consume the visible result limit or affect the outcome.
    for _ in 0..11 {
        index.entries.push(VectorMatch {
            object_id: hidden_id,
            chunk_ordinal: 0,
            start_byte: 0,
            end_byte: 12,
            similarity: 0.99,
        });
    }

    let hits = service
        .semantic_search(access(), "Servo browser article", &provider, &index, 1)
        .expect("semantic search");
    assert_eq!(
        *index.permitted_seen.borrow(),
        [visible_id],
        "hidden identities must not reach the vector index"
    );
    assert_eq!(hits.len(), 1, "hidden index results must be discarded");
    assert_eq!(hits[0].record.object_id, visible_id);
    assert_eq!(hits[0].record.title, "Servo article");
    assert_eq!(hits[0].chunk_ordinal, 0);
    assert_eq!(hits[0].similarity, 0.75);
    assert_eq!(
        service.semantic_search(access(), "  ", &provider, &index, 10),
        Err(SemanticError::EmptyText)
    );
}

#[test]
fn semantic_search_rechecks_visibility_after_the_index_ranks_matches() {
    use alloc::{boxed::Box, rc::Rc};
    use core::cell::Cell;

    struct Visibility(Rc<Cell<Option<ObjectId>>>);
    impl VisibilityFilter for Visibility {
        fn can_read_object(&self, _: AccessContext, record: &MetadataRecord) -> bool {
            self.0.get() != Some(record.object_id)
        }
        fn can_read_workspace(&self, _: AccessContext, _: &Workspace) -> bool {
            false
        }
    }

    let denied = Rc::new(Cell::new(None));
    let mut service =
        SearchService::open(MemoryBackend::default(), Visibility(denied.clone())).unwrap();
    let first = public_record(1, "top match");
    let second = public_record(2, "other match");
    service.upsert_record(first.clone()).unwrap();
    service.upsert_record(second.clone()).unwrap();
    let candidate = |object_id, similarity| VectorMatch {
        object_id,
        chunk_ordinal: 0,
        start_byte: 0,
        end_byte: 4,
        similarity,
    };
    let revoked = first.object_id;
    let policy = denied.clone();
    let mut index = FixtureVectorIndex {
        entries: vec![candidate(revoked, 0.99), candidate(second.object_id, 0.75)],
        before_return: Some(Box::new(move || policy.set(Some(revoked)))),
        ..FixtureVectorIndex::default()
    };
    let search = |index: &FixtureVectorIndex| {
        service
            .semantic_search(access(), "match", &FixedEmbeddingProvider, index, 2)
            .unwrap()
    };
    let hits = search(&index);
    assert_eq!(*index.permitted_seen.borrow(), [revoked, second.object_id]);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].record, second);
    assert_eq!(hits[0].similarity, 0.75);

    index.before_return = None;
    denied.set(None);
    let restored = search(&index);
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].record, first);
    assert_eq!(restored[1].record, second);
}
