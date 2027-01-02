use alloc::{
    collections::BTreeSet,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::cmp::{Ordering, Reverse};

use nagi_model::{AppId, AppSessionId, ObjectId, WorkspaceId};

use crate::semantic::{
    chunk_text, EmbeddingProvider, EmbeddingPurpose, IndexedChunk, SemanticError, SemanticHit,
    VectorIndex,
};
use crate::{
    guest::{GuestSnapshotBackend, SnapshotFileStore},
    model::{
        AccessContext, AttributeMatch, MetadataRecord, ModelError, Relation, RelationDirection,
        SearchError, SearchHit, SearchMatch, SearchQuery, SearchResponse, SearchSort,
        VisibilityFilter, Workspace, WorkspaceGroup, WorkspaceHit, MAX_ATTRIBUTES,
        MAX_ATTRIBUTE_BYTES, MAX_TAGS, MAX_TAG_BYTES,
    },
    store::{MetadataStore, MetadataStoreError, SnapshotBackend},
};

const MAX_RELATION_DEPTH: usize = 8;
const MAX_RELATION_NODES: usize = 256;

#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllVisibility;

impl VisibilityFilter for DenyAllVisibility {
    fn can_read_object(&self, _access: AccessContext, _record: &MetadataRecord) -> bool {
        false
    }

    fn can_read_workspace(&self, _access: AccessContext, _workspace: &Workspace) -> bool {
        false
    }
}

/// Failures when a trusted producer stages its stale-record deletion inputs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProducerScanError {
    Allocation,
    MissingProducerKey,
}

/// Search always receives an explicit policy implementation. `AccessContext`
/// is input to that policy, not proof of authority; production integration
/// must derive the context from a trusted capability-checked caller.
pub struct SearchService<B, V> {
    store: MetadataStore<B>,
    visibility: V,
}

impl<F: SnapshotFileStore, V: VisibilityFilter> SearchService<GuestSnapshotBackend<F>, V> {
    /// Open the verified snapshot and return the manifest generation used to
    /// initialize this service. The generation describes only the opened state.
    pub fn open_with_committed_generation(
        mut backend: GuestSnapshotBackend<F>,
        visibility: V,
    ) -> Result<(Self, Option<u64>), MetadataStoreError> {
        let loaded = backend
            .load_committed_snapshot()
            .map_err(MetadataStoreError::Backend)?;
        let generation = loaded.as_ref().map(|(generation, _)| *generation);
        let bytes = loaded.as_ref().map(|(_, bytes)| bytes.as_slice());
        let store = MetadataStore::from_snapshot(backend, bytes)?;
        Ok((Self { store, visibility }, generation))
    }
}

impl<B: SnapshotBackend, V: VisibilityFilter> SearchService<B, V> {
    pub fn open(backend: B, visibility: V) -> Result<Self, MetadataStoreError> {
        Ok(Self {
            store: MetadataStore::open(backend)?,
            visibility,
        })
    }

    /// True after an uncertain commit or failed reload. Reads still use the
    /// last confirmed view; callers must not treat that view as current.
    pub fn requires_reload(&self) -> bool {
        self.store.requires_reload()
    }

    /// Recover the complete metadata state before allowing more mutations.
    pub fn reload(&mut self) -> Result<(), MetadataStoreError> {
        self.store.reload()
    }

    pub fn upsert_record(&mut self, record: MetadataRecord) -> Result<(), MetadataStoreError> {
        self.store.upsert_record(record)
    }

    /// Find metadata previously published by a trusted producer. This API is
    /// for the in-process producer adapter only; user-facing callers must use
    /// `search` or `get_object`, which apply the configured visibility policy.
    pub fn producer_records(
        &self,
        producer_id: &str,
        source_app: AppId,
        source_session: AppSessionId,
    ) -> Vec<MetadataRecord> {
        self.producer_records_ref(producer_id, source_app, source_session)
            .cloned()
            .collect()
    }

    /// Borrow producer metadata without cloning. This is the same trusted
    /// in-process boundary as producer_records, not an application query.
    /// Includes tombstones so stable producer identities can be recovered.
    pub fn producer_records_ref<'a>(
        &'a self,
        producer_id: &'a str,
        source_app: AppId,
        source_session: AppSessionId,
    ) -> impl Iterator<Item = &'a MetadataRecord> + 'a {
        self.store.records().filter(move |record| {
            record.source_app == Some(source_app)
                && record.source_session == Some(source_session)
                && record
                    .attributes
                    .get(crate::adapters::PRODUCER_ID_ATTRIBUTE)
                    .is_some_and(|value| value == producer_id)
        })
    }

    /// Stage stale producer identities/timestamps without cloning metadata.
    /// Same trusted boundary and tombstone inclusion as producer_records.
    /// All validation/allocation completes before the caller starts deletion;
    /// this does not make the later multi-write deletion transaction atomic.
    pub fn try_stale_producer_records(
        &self,
        producer_id: &str,
        source_app: AppId,
        source_session: AppSessionId,
        present_keys: &BTreeSet<String>,
    ) -> Result<Vec<(ObjectId, Option<i64>)>, ProducerScanError> {
        let mut stale = Vec::new();
        for record in self.producer_records_ref(producer_id, source_app, source_session) {
            let key = record
                .attributes
                .get(crate::adapters::PRODUCER_KEY_ATTRIBUTE)
                .ok_or(ProducerScanError::MissingProducerKey)?;
            if !present_keys.contains(key) {
                stale
                    .try_reserve(1)
                    .map_err(|_| ProducerScanError::Allocation)?;
                stale.push((record.object_id, record.modified_at));
            }
        }
        Ok(stale)
    }

    /// Resolve a producer-owned key to its durable Search ObjectId, including
    /// tombstoned records so a restored source entry retains its identity.
    pub fn producer_object_id(
        &self,
        producer_id: &str,
        producer_key: &str,
        source_app: AppId,
        source_session: AppSessionId,
    ) -> Option<ObjectId> {
        self.producer_records_ref(producer_id, source_app, source_session)
            .find(|record| {
                record
                    .attributes
                    .get(crate::adapters::PRODUCER_KEY_ATTRIBUTE)
                    .is_some_and(|value| value == producer_key)
            })
            .map(|record| record.object_id)
    }

    /// Allocate an ID above every persisted record, including tombstones.
    /// The caller persists it immediately in the producer record.
    pub fn next_object_id(&self) -> Option<ObjectId> {
        self.store
            .records()
            .map(|record| record.object_id.0)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .map(ObjectId)
    }

    pub fn remove_record(
        &mut self,
        object_id: ObjectId,
        deleted_at: i64,
    ) -> Result<bool, MetadataStoreError> {
        self.store.remove_record(object_id, deleted_at)
    }

    pub fn upsert_workspace(&mut self, workspace: Workspace) -> Result<(), MetadataStoreError> {
        self.store.upsert_workspace(workspace)
    }

    pub fn remove_workspace(
        &mut self,
        workspace_id: WorkspaceId,
    ) -> Result<bool, MetadataStoreError> {
        self.store.remove_workspace(workspace_id)
    }

    pub fn add_workspace_object(
        &mut self,
        workspace_id: WorkspaceId,
        object_id: ObjectId,
    ) -> Result<bool, MetadataStoreError> {
        self.store.add_workspace_object(workspace_id, object_id)
    }

    pub fn remove_workspace_object(
        &mut self,
        workspace_id: WorkspaceId,
        object_id: ObjectId,
    ) -> Result<bool, MetadataStoreError> {
        self.store.remove_workspace_object(workspace_id, object_id)
    }

    pub fn link_session(
        &mut self,
        workspace_id: WorkspaceId,
        session: crate::WorkspaceSession,
    ) -> Result<bool, MetadataStoreError> {
        self.store.link_session(workspace_id, session)
    }

    pub fn add_relation(&mut self, relation: Relation) -> Result<bool, MetadataStoreError> {
        self.store.add_relation(relation)
    }

    pub fn remove_relation(&mut self, relation: Relation) -> Result<bool, MetadataStoreError> {
        self.store.remove_relation(relation)
    }

    /// An unauthorized or unknown identity has the same observable result:
    /// `None`. Callers cannot use this API to probe metadata existence.
    pub fn get_object(&self, access: AccessContext, object_id: ObjectId) -> Option<MetadataRecord> {
        self.get_object_ref(access, object_id).cloned()
    }

    /// A lifetime-bound authorized record. Like get_object, this hides missing,
    /// denied and tombstoned identities. It performs no owned metadata copy.
    pub fn get_object_ref(
        &self,
        access: AccessContext,
        object_id: ObjectId,
    ) -> Option<&MetadataRecord> {
        let record = self.store.record(object_id)?;
        if record.tombstoned_at.is_some() || !self.visibility.can_read_object(access, record) {
            return None;
        }
        Some(record)
    }

    /// Resolve File titles for an authorized workspace without cloning owned
    /// BTree metadata. Keeps request order and duplicates. Invalid membership,
    /// hidden/tombstoned/missing objects and non-File kinds return Ok(None).
    /// Only output Vec/String allocations are owned here; policy callbacks
    /// and the backing allocator retain their separate failure contracts.
    pub fn try_workspace_file_titles(
        &self,
        access: AccessContext,
        workspace_id: WorkspaceId,
        object_ids: &[u64],
    ) -> Result<Option<Vec<String>>, MetadataStoreError> {
        let Some(workspace) = self.visible_workspace(access, workspace_id) else {
            return Ok(None);
        };
        // Validate every requested identity before allocating output. References
        // remain borrowed from immutable service state until the operation ends.
        let mut titles = Vec::new();
        // Do not collect references: even that would add an avoidable allocation.
        for raw_id in object_ids {
            let id = ObjectId(*raw_id);
            if !workspace.objects.contains(&id) {
                return Ok(None);
            }
            let Some(record) = self.get_object_ref(access, id) else {
                return Ok(None);
            };
            if record.kind != crate::ObjectKind::File {
                return Ok(None);
            }
        }
        titles
            .try_reserve_exact(object_ids.len())
            .map_err(|_| MetadataStoreError::Backend(crate::BackendError::Io))?;
        for raw_id in object_ids {
            // Policy is applied once in the validation pass above. Re-read only
            // immutable service data; do not invoke a possibly stateful policy
            // again between permission validation and copying each title.
            let Some(record) = self.store.record(ObjectId(*raw_id)) else {
                return Ok(None);
            };
            let mut title = String::new();
            title
                .try_reserve_exact(record.title.len())
                .map_err(|_| MetadataStoreError::Backend(crate::BackendError::Io))?;
            title.push_str(&record.title);
            titles.push(title);
        }
        Ok(Some(titles))
    }

    pub fn get_workspace(
        &self,
        access: AccessContext,
        workspace_id: WorkspaceId,
    ) -> Option<Workspace> {
        let workspace = self.store.workspace(workspace_id)?;
        if !self.visibility.can_read_workspace(access, workspace) {
            return None;
        }
        let mut visible = workspace.clone();
        visible
            .objects
            .retain(|id| self.visible_object(access, *id).is_some());
        visible.sessions.retain(|session| {
            self.visibility
                .can_read_workspace_session(access, workspace, *session)
        });
        Some(visible)
    }

    /// Returns only caller-visible matches. There is intentionally no total
    /// database count, facet count, or pre-filter result count in this API.
    pub fn search(
        &self,
        access: AccessContext,
        query: &SearchQuery,
    ) -> Result<SearchResponse, SearchError> {
        validate_query(query)?;
        if query.limit == 0 {
            return Ok(SearchResponse::default());
        }

        let scoped_workspace = match query.workspace {
            Some(id) => match self.visible_workspace(access, id) {
                Some(workspace) => Some(workspace),
                None => return Ok(SearchResponse::default()),
            },
            None => None,
        };
        let related_record = match query.related_to {
            Some(id) => match self.visible_object(access, id) {
                Some(record) => Some(record),
                None => return Ok(SearchResponse::default()),
            },
            None => None,
        };
        let relation_map = related_record
            .as_ref()
            .map(|related| self.visible_relation_matches(access, related.object_id, query));

        let text = query.text.as_deref().map(str::to_lowercase);
        let mut objects = Vec::new();
        for record in self.store.records() {
            // This check precedes any query field inspection or rationale
            // construction so hidden metadata cannot affect observable output.
            if record.tombstoned_at.is_some() || !self.visibility.can_read_object(access, record) {
                continue;
            }
            if scoped_workspace
                .is_some_and(|workspace| !workspace.objects.contains(&record.object_id))
            {
                continue;
            }
            let relation_matches = relation_map
                .as_ref()
                .and_then(|matches| matches.get(&record.object_id))
                .cloned()
                .unwrap_or_default();
            if related_record.is_some() && relation_matches.is_empty() {
                continue;
            }
            if let Some(hit) = match_object(record, query, text.as_deref(), relation_matches) {
                objects.push(hit);
            }
        }
        sort_hits(&mut objects, query.sort);
        objects.truncate(query.limit);

        let mut workspaces = Vec::new();
        if query.kind.is_none() && query.related_to.is_none() {
            for workspace in self.store.workspaces() {
                // Workspace authorization also precedes field inspection.
                if !self.visibility.can_read_workspace(access, workspace) {
                    continue;
                }
                if let Some(hit) = match_workspace(workspace, query, text.as_deref()) {
                    workspaces.push(hit);
                }
            }
            sort_workspace_hits(&mut workspaces, query.sort);
            workspaces.truncate(query.limit);
        }

        let visible_ids: BTreeSet<ObjectId> =
            objects.iter().map(|hit| hit.record.object_id).collect();
        let result_order = objects
            .iter()
            .enumerate()
            .map(|(index, hit)| (hit.record.object_id, index))
            .collect::<alloc::collections::BTreeMap<_, _>>();
        let mut groups = Vec::new();
        for workspace in self.store.workspaces() {
            if query
                .workspace
                .is_some_and(|id| id != workspace.workspace_id)
            {
                continue;
            }
            if !self.visibility.can_read_workspace(access, workspace) {
                continue;
            }
            let mut object_ids: Vec<ObjectId> = workspace
                .objects
                .iter()
                .copied()
                .filter(|id| visible_ids.contains(id))
                .collect();
            if !object_ids.is_empty() {
                object_ids.sort_by_key(|id| result_order.get(id).copied().unwrap_or(usize::MAX));
                groups.push(WorkspaceGroup {
                    workspace_id: workspace.workspace_id,
                    title: workspace.title.clone(),
                    object_ids,
                });
            }
        }
        groups.sort_by_key(|group| group.workspace_id);

        Ok(SearchResponse {
            objects,
            workspaces,
            workspace_groups: groups,
        })
    }

    /// Replace semantic content for a caller-visible object. The provider and
    /// index are injected so model/runtime choices remain replaceable. A
    /// successful operation replaces all of this object's indexed chunks.
    pub fn index_semantic_text<P: EmbeddingProvider, I: VectorIndex>(
        &self,
        access: AccessContext,
        object_id: ObjectId,
        text: &str,
        provider: &P,
        index: &mut I,
    ) -> Result<usize, SemanticError> {
        if self.visible_object(access, object_id).is_none() {
            return Err(SemanticError::ObjectNotVisible);
        }

        let chunks = chunk_text(object_id, text)?;
        let mut indexed = Vec::new();
        // Reserve the entire staging array before invoking the provider. Pushes
        // below then cannot allocate, and failure leaves the index untouched.
        indexed
            .try_reserve_exact(chunks.len())
            .map_err(|_| SemanticError::IndexCapacity)?;
        let mut dimensions = index.dimensions();
        for chunk in chunks {
            let embedding = provider.embed(EmbeddingPurpose::Passage, &chunk.text)?;
            if dimensions.is_some_and(|expected| expected != embedding.dimensions()) {
                return Err(SemanticError::DimensionMismatch);
            }
            dimensions = Some(embedding.dimensions());
            indexed.push(IndexedChunk { chunk, embedding });
        }
        let count = indexed.len();
        index
            .replace_object(object_id, &indexed)
            .map_err(map_vector_index_error)?;
        Ok(count)
    }

    /// Search semantic chunks only after deriving the caller-visible object
    /// allowlist. The index receives no hidden ObjectIds, and its response is
    /// checked again before metadata is returned to the caller.
    pub fn semantic_search<P: EmbeddingProvider, I: VectorIndex>(
        &self,
        access: AccessContext,
        query: &str,
        provider: &P,
        index: &I,
        limit: usize,
    ) -> Result<Vec<SemanticHit>, SemanticError> {
        if query.trim().is_empty() {
            return Err(SemanticError::EmptyText);
        }
        if query.len() > crate::semantic::MAX_SEMANTIC_QUERY_BYTES {
            return Err(SemanticError::QueryTooLong);
        }
        if limit == 0 || limit > crate::semantic::MAX_SEMANTIC_RESULTS {
            return Err(SemanticError::InvalidLimit);
        }

        let permitted_objects: Vec<ObjectId> = self
            .store
            .records()
            .filter(|record| {
                record.tombstoned_at.is_none() && self.visibility.can_read_object(access, record)
            })
            .map(|record| record.object_id)
            .collect();
        if permitted_objects.is_empty() {
            return Ok(Vec::new());
        }
        let permitted: BTreeSet<ObjectId> = permitted_objects.iter().copied().collect();

        let query_embedding = provider.embed(EmbeddingPurpose::Query, query)?;
        if index
            .dimensions()
            .is_some_and(|expected| expected != query_embedding.dimensions())
        {
            return Err(SemanticError::DimensionMismatch);
        }
        let matches = index
            .search(&query_embedding, &permitted_objects, limit)
            .map_err(map_vector_index_error)?;
        if matches
            .iter()
            .filter(|candidate| permitted.contains(&candidate.object_id))
            .count()
            > limit
        {
            return Err(SemanticError::InvalidIndexResult);
        }

        let mut best_by_object = alloc::collections::BTreeMap::new();
        for candidate in matches {
            // Ignore unauthorized output before inspecting any of its fields.
            if !permitted.contains(&candidate.object_id) {
                continue;
            }
            if !candidate.similarity.is_finite()
                || !(-1.0..=1.0).contains(&candidate.similarity)
                || usize::from(candidate.chunk_ordinal)
                    >= crate::semantic::MAX_SEMANTIC_CHUNKS_PER_OBJECT
                || candidate.start_byte >= candidate.end_byte
                || candidate.end_byte as usize > crate::semantic::MAX_SEMANTIC_SOURCE_BYTES
            {
                return Err(SemanticError::InvalidIndexResult);
            }
            let replace = best_by_object.get(&candidate.object_id).is_none_or(
                |existing: &crate::semantic::VectorMatch| {
                    candidate.similarity > existing.similarity
                        || (candidate.similarity == existing.similarity
                            && candidate.chunk_ordinal < existing.chunk_ordinal)
                },
            );
            if replace {
                best_by_object.insert(candidate.object_id, candidate);
            }
        }

        let mut hits = Vec::with_capacity(best_by_object.len());
        for (object_id, candidate) in best_by_object {
            let Some(record) = self.visible_object(access, object_id) else {
                continue;
            };
            hits.push(SemanticHit {
                record: record.clone(),
                chunk_ordinal: candidate.chunk_ordinal,
                start_byte: candidate.start_byte,
                end_byte: candidate.end_byte,
                similarity: candidate.similarity,
            });
        }
        hits.sort_by(|left, right| {
            right
                .similarity
                .partial_cmp(&left.similarity)
                .unwrap_or(Ordering::Equal)
                .then_with(|| left.record.object_id.cmp(&right.record.object_id))
        });
        hits.truncate(limit);
        Ok(hits)
    }

    /// Traverse only direct stored relations, in stable ObjectId order. A
    /// denied node is not returned and is not used as a bridge to other nodes.
    pub fn related_objects(
        &self,
        access: AccessContext,
        start: ObjectId,
        direction: RelationDirection,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<Vec<ObjectId>, SearchError> {
        if max_depth == 0
            || max_depth > MAX_RELATION_DEPTH
            || max_nodes == 0
            || max_nodes > MAX_RELATION_NODES
        {
            return Err(SearchError::InvalidTraversalBound);
        }
        if self.visible_object(access, start).is_none() {
            return Ok(Vec::new());
        }

        let mut visited = BTreeSet::new();
        visited.insert(start);
        let mut frontier = vec![start];
        let mut results = Vec::new();
        for _ in 0..max_depth {
            let mut next_frontier = BTreeSet::new();
            for current in frontier {
                for relation in self.store.relations() {
                    let candidate = match direction {
                        RelationDirection::Either if relation.source == current => {
                            Some(relation.target)
                        }
                        RelationDirection::Either if relation.target == current => {
                            Some(relation.source)
                        }
                        RelationDirection::Outgoing if relation.source == current => {
                            Some(relation.target)
                        }
                        RelationDirection::Incoming if relation.target == current => {
                            Some(relation.source)
                        }
                        _ => None,
                    };
                    let Some(candidate) = candidate else { continue };
                    if visited.contains(&candidate)
                        || self.visible_object(access, candidate).is_none()
                    {
                        continue;
                    }
                    if results.len() >= max_nodes {
                        break;
                    }
                    visited.insert(candidate);
                    next_frontier.insert(candidate);
                    results.push(candidate);
                }
            }
            if next_frontier.is_empty() || results.len() >= max_nodes {
                break;
            }
            frontier = next_frontier.into_iter().collect();
        }
        Ok(results)
    }

    fn visible_object(&self, access: AccessContext, id: ObjectId) -> Option<&MetadataRecord> {
        let record = self.store.record(id)?;
        (record.tombstoned_at.is_none() && self.visibility.can_read_object(access, record))
            .then_some(record)
    }

    fn visible_workspace(&self, access: AccessContext, id: WorkspaceId) -> Option<&Workspace> {
        let workspace = self.store.workspace(id)?;
        self.visibility
            .can_read_workspace(access, workspace)
            .then_some(workspace)
    }

    fn visible_relation_matches(
        &self,
        access: AccessContext,
        related: ObjectId,
        query: &SearchQuery,
    ) -> alloc::collections::BTreeMap<ObjectId, Vec<SearchMatch>> {
        let mut matches = alloc::collections::BTreeMap::new();
        for relation in self.store.relations() {
            let candidate = match query.relation_direction {
                RelationDirection::Either if relation.source == related => Some(relation.target),
                RelationDirection::Either if relation.target == related => Some(relation.source),
                RelationDirection::Outgoing if relation.source == related => Some(relation.target),
                RelationDirection::Incoming if relation.target == related => Some(relation.source),
                _ => None,
            };
            let Some(candidate) = candidate else { continue };
            // Both endpoints are authorized before the relation rationale
            // reaches the caller; provenance remains explicit.
            if self.visible_object_for_relation_endpoint(access, candidate)
                && self.visible_object_for_relation_endpoint(access, related)
            {
                matches
                    .entry(candidate)
                    .or_insert_with(Vec::new)
                    .push(SearchMatch::Relation {
                        kind: relation.kind,
                        provenance: relation.provenance,
                    });
            }
        }
        matches
    }

    fn visible_object_for_relation_endpoint(&self, access: AccessContext, id: ObjectId) -> bool {
        let Some(record) = self.store.record(id) else {
            return false;
        };
        record.tombstoned_at.is_none() && self.visibility.can_read_object(access, record)
    }
}

fn map_vector_index_error(error: crate::semantic::VectorIndexError) -> SemanticError {
    match error {
        crate::semantic::VectorIndexError::Unavailable
        | crate::semantic::VectorIndexError::RecoveryRequired => SemanticError::IndexUnavailable,
        crate::semantic::VectorIndexError::Capacity => SemanticError::IndexCapacity,
        crate::semantic::VectorIndexError::DimensionMismatch => SemanticError::DimensionMismatch,
        crate::semantic::VectorIndexError::InvalidEmbeddingSpace => {
            SemanticError::InvalidEmbeddingSpace
        }
        crate::semantic::VectorIndexError::EmbeddingSpaceMismatch => {
            SemanticError::EmbeddingSpaceMismatch
        }
        crate::semantic::VectorIndexError::InvalidLimit => SemanticError::InvalidLimit,
        crate::semantic::VectorIndexError::InvalidChunkMetadata => {
            SemanticError::InvalidIndexResult
        }
    }
}

fn validate_query(query: &SearchQuery) -> Result<(), SearchError> {
    if query.limit > crate::model::MAX_SEARCH_RESULTS {
        return Err(SearchError::InvalidModel(ModelError::SearchLimitExceeded));
    }
    if query
        .text
        .as_ref()
        .is_some_and(|text| text.trim().is_empty())
    {
        return Err(SearchError::InvalidModel(ModelError::EmptyTextQuery));
    }
    if query.tags_any.len() > MAX_TAGS {
        return Err(SearchError::InvalidModel(ModelError::TooManyTags));
    }
    for tag in &query.tags_any {
        if tag.len() > MAX_TAG_BYTES {
            return Err(SearchError::InvalidModel(ModelError::TagTooLong));
        }
        if tag.trim().is_empty() {
            return Err(SearchError::InvalidModel(ModelError::EmptyTag));
        }
    }
    if query.attributes_all.len() > MAX_ATTRIBUTES {
        return Err(SearchError::InvalidModel(ModelError::TooManyAttributes));
    }
    for AttributeMatch { key, value } in &query.attributes_all {
        if key.len() > MAX_ATTRIBUTE_BYTES || value.len() > MAX_ATTRIBUTE_BYTES {
            return Err(SearchError::InvalidModel(ModelError::AttributeTooLong));
        }
        if key.trim().is_empty() {
            return Err(SearchError::InvalidModel(ModelError::EmptyAttributeKey));
        }
    }
    for range in [query.created, query.modified, query.observed]
        .into_iter()
        .flatten()
    {
        range.validate().map_err(SearchError::InvalidModel)?;
    }
    Ok(())
}

fn match_object(
    record: &MetadataRecord,
    query: &SearchQuery,
    text: Option<&str>,
    relation_matches: Vec<SearchMatch>,
) -> Option<SearchHit> {
    if query.kind.is_some_and(|kind| kind != record.kind)
        || query
            .source_app
            .is_some_and(|app| record.source_app != Some(app))
    {
        return None;
    }
    let mut rationale = Vec::new();
    if let Some(text) = text {
        let title = record.title.to_lowercase();
        let mut text_matched = false;
        if title == text {
            rationale.push(SearchMatch::TitleExact);
            text_matched = true;
        } else if title.starts_with(text) {
            rationale.push(SearchMatch::TitlePrefix);
            text_matched = true;
        } else if title.contains(text) {
            rationale.push(SearchMatch::TitleSubstring);
            text_matched = true;
        }
        for tag in &record.tags {
            if tag.to_lowercase().contains(text) {
                rationale.push(SearchMatch::Tag(tag.clone()));
                text_matched = true;
            }
        }
        for (key, value) in &record.attributes {
            if key.to_lowercase().contains(text) || value.to_lowercase().contains(text) {
                rationale.push(SearchMatch::Attribute(key.clone()));
                text_matched = true;
            }
        }
        if !text_matched {
            return None;
        }
    }
    if query.kind.is_some() {
        rationale.push(SearchMatch::Kind);
    }
    if query.source_app.is_some() {
        rationale.push(SearchMatch::SourceApplication);
    }
    if !query.tags_any.is_empty() {
        let matched: Vec<String> = query
            .tags_any
            .iter()
            .filter(|needle| {
                record
                    .tags
                    .iter()
                    .any(|tag| tag.eq_ignore_ascii_case(needle))
            })
            .map(ToString::to_string)
            .collect();
        if matched.is_empty() {
            return None;
        }
        rationale.extend(matched.into_iter().map(SearchMatch::Tag));
    }
    for attribute in &query.attributes_all {
        if !record.attributes.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case(&attribute.key) && value.eq_ignore_ascii_case(&attribute.value)
        }) {
            return None;
        }
        rationale.push(SearchMatch::Attribute(attribute.key.clone()));
    }
    for (range, value, reason) in [
        (query.created, record.created_at, SearchMatch::CreatedTime),
        (
            query.modified,
            record.modified_at,
            SearchMatch::ModifiedTime,
        ),
        (
            query.observed,
            record.observed_at,
            SearchMatch::ObservedTime,
        ),
    ] {
        if let Some(range) = range {
            if !range.contains(value) {
                return None;
            }
            rationale.push(reason);
        }
    }
    if let Some(workspace_id) = query.workspace {
        rationale.push(SearchMatch::Workspace(workspace_id));
    }
    rationale.extend(relation_matches);
    Some(SearchHit {
        record: record.clone(),
        rationale,
    })
}

fn match_workspace(
    workspace: &Workspace,
    query: &SearchQuery,
    text: Option<&str>,
) -> Option<WorkspaceHit> {
    if query
        .workspace
        .is_some_and(|id| id != workspace.workspace_id)
    {
        return None;
    }
    if query
        .source_app
        .is_some_and(|app| workspace.owner_app != Some(app))
    {
        return None;
    }
    // A Workspace has no observed time, so like an object without one it
    // cannot satisfy an observed-time window.
    if query.observed.is_some() {
        return None;
    }
    let mut rationale = Vec::new();
    if let Some(needle) = text {
        let title = workspace.title.to_lowercase();
        if title == needle {
            rationale.push(SearchMatch::TitleExact);
        } else if title.starts_with(needle) {
            rationale.push(SearchMatch::TitlePrefix);
        } else if title.contains(needle) {
            rationale.push(SearchMatch::TitleSubstring);
        } else {
            for tag in &workspace.tags {
                if tag.to_lowercase().contains(needle) {
                    rationale.push(SearchMatch::Tag(tag.clone()));
                }
            }
            for (key, value) in &workspace.attributes {
                if key.to_lowercase().contains(needle) || value.to_lowercase().contains(needle) {
                    rationale.push(SearchMatch::Attribute(key.clone()));
                }
            }
            if rationale.is_empty() {
                return None;
            }
        }
    }
    if query.source_app.is_some() {
        rationale.push(SearchMatch::SourceApplication);
    }
    if !query.tags_any.is_empty() {
        let matched: Vec<String> = query
            .tags_any
            .iter()
            .filter(|needle| {
                workspace
                    .tags
                    .iter()
                    .any(|tag| tag.eq_ignore_ascii_case(needle))
            })
            .map(ToString::to_string)
            .collect();
        if matched.is_empty() {
            return None;
        }
        rationale.extend(matched.into_iter().map(SearchMatch::Tag));
    }
    for attribute in &query.attributes_all {
        if !workspace.attributes.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case(&attribute.key) && value.eq_ignore_ascii_case(&attribute.value)
        }) {
            return None;
        }
        rationale.push(SearchMatch::Attribute(attribute.key.clone()));
    }
    if let Some(range) = query.created {
        if !range.contains(workspace.created_at) {
            return None;
        }
        rationale.push(SearchMatch::CreatedTime);
    }
    if let Some(range) = query.modified {
        if !range.contains(workspace.modified_at) {
            return None;
        }
        rationale.push(SearchMatch::ModifiedTime);
    }
    Some(WorkspaceHit {
        workspace_id: workspace.workspace_id,
        title: workspace.title.clone(),
        modified_at: workspace.modified_at,
        rationale,
    })
}

fn sort_hits(hits: &mut [SearchHit], sort: SearchSort) {
    match sort {
        SearchSort::Relevance => hits.sort_by_cached_key(|hit| {
            (
                Reverse(relevance(hit)),
                Reverse(hit.record.modified_at),
                hit.record.object_id,
            )
        }),
        SearchSort::ModifiedNewest => {
            hits.sort_by_key(|hit| (Reverse(hit.record.modified_at), hit.record.object_id))
        }
        SearchSort::TitleAscending => {
            hits.sort_by_cached_key(|hit| (hit.record.title.to_lowercase(), hit.record.object_id))
        }
        SearchSort::ObjectIdAscending => hits.sort_by_key(|hit| hit.record.object_id),
    }
}

fn relevance(hit: &SearchHit) -> u8 {
    if hit.rationale.contains(&SearchMatch::TitleExact) {
        4
    } else if hit.rationale.contains(&SearchMatch::TitlePrefix) {
        3
    } else if hit.rationale.contains(&SearchMatch::TitleSubstring) {
        2
    } else {
        1
    }
}

fn sort_workspace_hits(hits: &mut [WorkspaceHit], sort: SearchSort) {
    match sort {
        SearchSort::Relevance => hits.sort_by_cached_key(|hit| {
            (
                Reverse(workspace_relevance(hit)),
                hit.title.to_lowercase(),
                hit.workspace_id,
            )
        }),
        SearchSort::ModifiedNewest => hits.sort_by_cached_key(|hit| {
            (
                Reverse(hit.modified_at),
                hit.title.to_lowercase(),
                hit.workspace_id,
            )
        }),
        SearchSort::TitleAscending => {
            hits.sort_by_cached_key(|hit| (hit.title.to_lowercase(), hit.workspace_id))
        }
        SearchSort::ObjectIdAscending => hits.sort_by_key(|hit| hit.workspace_id),
    }
}

fn workspace_relevance(hit: &WorkspaceHit) -> u8 {
    if hit.rationale.contains(&SearchMatch::TitleExact) {
        4
    } else if hit.rationale.contains(&SearchMatch::TitlePrefix) {
        3
    } else if hit.rationale.contains(&SearchMatch::TitleSubstring) {
        2
    } else {
        1
    }
}
