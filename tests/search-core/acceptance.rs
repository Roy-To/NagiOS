//! SEARCH-CORE-01 host Foundation acceptance tests.
//!
//! Every test is deterministic: no clock, randomness, threads, or host
//! filesystem. Persistence uses the in-memory reference backend.

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};

use nagi_search_core::{
    nagi_model::{AppId, AppSessionId, ObjectId},
    nagi_search::{
        AccessContext, BackendError, MetadataRecord, MetadataStoreError, ModelError, ObjectKind,
        SearchError, SearchMatch, SearchQuery, SearchSort, SearchTimeRange, VisibilityFilter,
        VisibilityScope, Workspace, MAX_SEARCH_RESULTS,
    },
    DocumentRevision, IngestOutcome, LedgerError, MemorySnapshotBackend, ProviderAuthority,
    ProviderScope, RemoveOutcome, ScopedQuery, ScopedSearchResponse, SearchCore, SearchCoreError,
    CURRENT_LEDGER_VERSION, LEDGER_MAGIC, MAX_LEDGER_SNAPSHOT_BYTES, MAX_PROVIDERS,
    SEARCH_CORE_CONTRACT_VERSION,
};

const FILES: AppId = AppId(0x1001);
const NOTES: AppId = AppId(0x2002);
const ALBERT: AppId = AppId(0x3003);
const CALLER: AppId = AppId(0x9009);

/// Test-only caller policy: explicit deny list, Public readable, and
/// SourceApplication readable only by that application. Private is denied.
#[derive(Clone, Default)]
struct Policy {
    denied: Rc<RefCell<BTreeSet<ObjectId>>>,
}

impl Policy {
    fn deny(&self, id: u64) {
        self.denied.borrow_mut().insert(ObjectId(id));
    }
}

impl VisibilityFilter for Policy {
    fn can_read_object(&self, access: AccessContext, record: &MetadataRecord) -> bool {
        if self.denied.borrow().contains(&record.object_id) {
            return false;
        }
        match record.visibility {
            VisibilityScope::Public => true,
            VisibilityScope::SourceApplication => {
                access.app_id.is_some() && access.app_id == record.source_app
            }
            VisibilityScope::Private => false,
        }
    }

    fn can_read_workspace(&self, _access: AccessContext, _workspace: &Workspace) -> bool {
        true
    }
}

/// Test-only provider authority with revocation.
#[derive(Clone, Default)]
struct Authority {
    allowed: Rc<RefCell<BTreeSet<AppId>>>,
}

impl Authority {
    fn allowing(providers: &[AppId]) -> Self {
        let authority = Self::default();
        authority
            .allowed
            .borrow_mut()
            .extend(providers.iter().copied());
        authority
    }

    fn revoke(&self, provider: AppId) {
        self.allowed.borrow_mut().remove(&provider);
    }
}

impl ProviderAuthority for Authority {
    fn may_publish(&self, provider: AppId) -> bool {
        self.allowed.borrow().contains(&provider)
    }
}

type Core = SearchCore<MemorySnapshotBackend, MemorySnapshotBackend, Policy, Authority>;

struct Fixture {
    core: Core,
    metadata: MemorySnapshotBackend,
    ledger: MemorySnapshotBackend,
    policy: Policy,
    authority: Authority,
}

impl Fixture {
    fn new() -> Self {
        let metadata = MemorySnapshotBackend::new();
        let ledger = MemorySnapshotBackend::new();
        let policy = Policy::default();
        let authority = Authority::allowing(&[FILES, NOTES, ALBERT]);
        let mut core = SearchCore::open(
            metadata.clone(),
            ledger.clone(),
            policy.clone(),
            authority.clone(),
        )
        .expect("open empty core");
        core.register_provider(FILES).unwrap();
        core.register_provider(NOTES).unwrap();
        Self {
            core,
            metadata,
            ledger,
            policy,
            authority,
        }
    }

    fn reopen(&self) -> Result<Core, SearchCoreError> {
        SearchCore::open(
            self.metadata.clone(),
            self.ledger.clone(),
            self.policy.clone(),
            self.authority.clone(),
        )
    }
}

fn rev(value: u64) -> DocumentRevision {
    DocumentRevision::new(value).unwrap()
}

fn record(id: u64, title: &str) -> MetadataRecord {
    let mut record = MetadataRecord::new(ObjectId(id), ObjectKind::File, title);
    record.visibility = VisibilityScope::Public;
    record.modified_at = Some(1_000);
    record
}

fn caller() -> AccessContext {
    AccessContext::for_application(CALLER, AppSessionId(1))
}

fn text(value: &str) -> SearchQuery {
    SearchQuery {
        text: Some(value.into()),
        ..SearchQuery::default()
    }
}

fn ids(response: &ScopedSearchResponse) -> Vec<u64> {
    response
        .objects
        .iter()
        .map(|hit| hit.hit.record.object_id.0)
        .collect()
}

fn search(core: &Core, query: SearchQuery) -> ScopedSearchResponse {
    core.search(caller(), &ScopedQuery::all(query)).unwrap()
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn reseal(bytes: &mut [u8]) {
    let len = bytes.len() - 8;
    let checksum = fnv1a(&bytes[..len]);
    bytes[len..].copy_from_slice(&checksum.to_le_bytes());
}

#[test]
fn contract_version_and_revision_zero_are_explicit() {
    assert_eq!(SEARCH_CORE_CONTRACT_VERSION, 1);
    assert_eq!(CURRENT_LEDGER_VERSION, 1);
    assert_eq!(DocumentRevision::new(0), None);
    assert_eq!(rev(7).get(), 7);
}

#[test]
fn insert_then_query_returns_hit_with_provenance() {
    let mut fx = Fixture::new();
    assert_eq!(
        fx.core
            .upsert(FILES, rev(1), record(10, "Quarterly report.pdf"))
            .unwrap(),
        IngestOutcome::Applied
    );
    let response = search(&fx.core, text("quarterly"));
    assert_eq!(ids(&response), vec![10]);
    let hit = &response.objects[0];
    assert_eq!(hit.provider, FILES);
    assert_eq!(hit.revision, rev(1));
    assert_eq!(hit.hit.record.source_app, Some(FILES));
    assert!(hit.hit.rationale.contains(&SearchMatch::TitlePrefix));
}

#[test]
fn title_substrings_match_hiragana_katakana_and_fullwidth_alphanumerics() {
    let mut fx = Fixture::new();
    // Each miss skips a character inside the same title.
    let cases = [
        (10, "夏のひまわり畑", "まわ", "まり"),
        (20, "旅のアルバム整理", "ルバ", "ルム"),
        (30, "機材ＡＢＣ１２３一覧", "ｂｃ１２", "ｂｃ１３"),
    ];
    for (id, title, _, _) in cases {
        fx.core.upsert(FILES, rev(1), record(id, title)).unwrap();
    }

    for (id, _, needle, miss) in cases {
        let response = search(&fx.core, text(needle));
        assert_eq!(ids(&response), [id], "query {needle}");
        assert!(
            response.objects[0]
                .hit
                .rationale
                .contains(&SearchMatch::TitleSubstring),
            "query {needle}"
        );
        assert!(
            search(&fx.core, text(miss)).objects.is_empty(),
            "query {miss}"
        );
    }
}

#[test]
fn identical_replay_is_idempotent_and_does_not_rewrite() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(3), record(10, "Plan")).unwrap();
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();
    assert_eq!(
        fx.core.upsert(FILES, rev(3), record(10, "Plan")).unwrap(),
        IngestOutcome::Unchanged
    );
    assert_eq!(fx.metadata.writes(), metadata_writes);
    assert_eq!(fx.ledger.writes(), ledger_writes);
    assert_eq!(ids(&search(&fx.core, text("plan"))), vec![10]);
}

#[test]
fn newer_revision_replaces_content_incrementally() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "Draft")).unwrap();
    fx.core
        .upsert(NOTES, rev(4), record(20, "Draft notes"))
        .unwrap();
    fx.core.upsert(FILES, rev(2), record(10, "Final")).unwrap();

    let reopened = fx.reopen().unwrap();
    for core in [&fx.core, &reopened] {
        let draft = search(core, text("draft"));
        assert_eq!(ids(&draft), vec![20]);
        assert_eq!(draft.objects[0].revision, rev(4));
        assert_eq!(draft.objects[0].provider, NOTES);
        let final_version = search(core, text("final"));
        assert_eq!(ids(&final_version), vec![10]);
        assert_eq!(final_version.objects[0].revision, rev(2));
        assert_eq!(final_version.objects[0].provider, FILES);
        assert_eq!(core.revision(FILES, ObjectId(10)), Some(rev(2)));
    }
}

#[test]
fn rename_with_unpersisted_revision_does_not_displace_a_committed_hit_after_reopen() {
    let mut fx = Fixture::new();
    let mut original = record(10, "Draft report");
    original.location = Some("vfs://files/draft-report".into());
    let mut renamed = record(10, "Report");
    renamed.location = Some("vfs://archive/report".into());

    fx.core.upsert(FILES, rev(1), original).unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Report notes"))
        .unwrap();
    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.upsert(FILES, rev(2), renamed.clone()),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );

    let mut reopened = fx.reopen().unwrap();
    let query = SearchQuery {
        limit: 1,
        ..text("report")
    };
    assert_eq!(ids(&search(&reopened, query.clone())), vec![20]);
    assert_eq!(
        reopened
            .get(caller(), &ProviderScope::All, ObjectId(10))
            .unwrap(),
        None
    );

    fx.ledger.set_fail_writes(false);
    assert_eq!(
        reopened.upsert(FILES, rev(2), renamed).unwrap(),
        IngestOutcome::Applied
    );
    let reopened = fx.reopen().unwrap();
    let response = search(&reopened, query);
    assert_eq!(ids(&response), vec![10]);
    let hit = &response.objects[0];
    assert_eq!((hit.provider, hit.revision), (FILES, rev(2)));
    assert_eq!(
        hit.hit.record.location.as_deref(),
        Some("vfs://archive/report")
    );
    assert!(ids(&search(&reopened, text("draft"))).is_empty());
}

#[test]
fn remove_hides_object_from_search_and_lookup() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "Budget")).unwrap();
    assert_eq!(
        fx.core.remove(FILES, ObjectId(10), rev(2), 5_000).unwrap(),
        RemoveOutcome::Removed
    );
    assert!(ids(&search(&fx.core, text("budget"))).is_empty());
    assert!(ids(&search(&fx.core, SearchQuery::default())).is_empty());
    assert_eq!(
        fx.core
            .get(caller(), &ProviderScope::All, ObjectId(10))
            .unwrap(),
        None
    );
    assert_eq!(
        fx.core.remove(FILES, ObjectId(10), rev(2), 5_000).unwrap(),
        RemoveOutcome::AlreadyRemoved
    );
}

#[test]
fn search_returns_exactly_the_survivors_of_every_removal_subset() {
    let documents = [
        (10, FILES),
        (20, NOTES),
        (30, FILES),
        (40, NOTES),
        (50, FILES),
    ];
    let query = || SearchQuery {
        sort: SearchSort::ObjectIdAscending,
        ..text("report")
    };

    // Each bit selects one document for removal, including none and all.
    for mask in 0..(1 << documents.len()) {
        let mut fx = Fixture::new();
        let mut live = Vec::new();
        for (id, provider) in documents {
            fx.core
                .upsert(provider, rev(1), record(id, &format!("Report {id}")))
                .unwrap();
            live.push(id);
        }
        assert_eq!(ids(&search(&fx.core, query())), live);

        for (bit, (id, provider)) in documents.into_iter().enumerate() {
            if mask & (1 << bit) == 0 {
                continue;
            }
            assert_eq!(
                fx.core.remove(provider, ObjectId(id), rev(2), 5_000),
                Ok(RemoveOutcome::Removed)
            );
            live.retain(|&other| other != id);
            assert_eq!(
                ids(&search(&fx.core, query())),
                live,
                "mask {mask}, id {id}"
            );
        }

        let reopened = fx.reopen().unwrap();
        assert_eq!(ids(&search(&reopened, query())), live, "reopen mask {mask}");
    }
}

#[test]
fn stale_duplicate_and_conflicting_revisions_are_rejected() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(5), record(10, "Current"))
        .unwrap();
    assert_eq!(
        fx.core.upsert(FILES, rev(4), record(10, "Older")),
        Err(SearchCoreError::StaleRevision)
    );
    assert_eq!(
        fx.core.upsert(FILES, rev(5), record(10, "Different")),
        Err(SearchCoreError::RevisionConflict)
    );
    assert_eq!(
        fx.core.remove(FILES, ObjectId(10), rev(5), 1),
        Err(SearchCoreError::RevisionConflict)
    );
    assert_eq!(
        fx.core.remove(FILES, ObjectId(10), rev(4), 1),
        Err(SearchCoreError::StaleRevision)
    );
    assert_eq!(ids(&search(&fx.core, text("current"))), vec![10]);
    assert!(ids(&search(&fx.core, text("older"))).is_empty());
    assert!(ids(&search(&fx.core, text("different"))).is_empty());
}

#[test]
fn newer_remove_advances_only_the_tombstone_and_blocks_intermediate_replays() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "Plan")).unwrap();
    fx.core.remove(FILES, ObjectId(10), rev(2), 10).unwrap();
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();

    assert_eq!(
        fx.core.remove(FILES, ObjectId(10), rev(4), 20),
        Ok(RemoveOutcome::Removed)
    );
    assert_eq!(fx.metadata.writes(), metadata_writes);
    assert_eq!(fx.ledger.writes(), ledger_writes + 1);

    let mut reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(FILES, ObjectId(10)), Some(rev(4)));
    assert_eq!(
        reopened.upsert(FILES, rev(3), record(10, "Revised plan")),
        Err(SearchCoreError::StaleRevision)
    );
    assert!(ids(&search(&reopened, text("plan"))).is_empty());
}

#[test]
fn delayed_older_upsert_cannot_resurrect_removed_object() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(1), record(10, "Secret plan"))
        .unwrap();
    fx.core.remove(FILES, ObjectId(10), rev(2), 10).unwrap();
    assert_eq!(
        fx.core.upsert(FILES, rev(1), record(10, "Secret plan")),
        Err(SearchCoreError::StaleRevision)
    );
    assert_eq!(
        fx.core.upsert(FILES, rev(2), record(10, "Secret plan")),
        Err(SearchCoreError::RevisionConflict)
    );
    assert!(ids(&search(&fx.core, text("secret"))).is_empty());
    // A genuinely newer revision revives the identity.
    fx.core
        .upsert(FILES, rev(3), record(10, "Plan v3"))
        .unwrap();
    assert_eq!(ids(&search(&fx.core, text("plan"))), vec![10]);
}

#[test]
fn widening_visibility_alone_requires_a_new_revision() {
    let mut fx = Fixture::new();
    let public = record(10, "Plan");
    let mut private = public.clone();
    private.visibility = VisibilityScope::Private;
    fx.core.upsert(FILES, rev(1), private.clone()).unwrap();
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();

    assert_eq!(
        fx.core.upsert(FILES, rev(1), public.clone()),
        Err(SearchCoreError::RevisionConflict)
    );
    assert_eq!(fx.metadata.writes(), metadata_writes);
    assert_eq!(fx.ledger.writes(), ledger_writes);
    assert!(search(&fx.core, text("plan")).objects.is_empty());

    let mut reopened = fx.reopen().unwrap();
    assert_eq!(
        reopened.get(caller(), &ProviderScope::All, ObjectId(10)),
        Ok(None)
    );
    assert_eq!(
        reopened.upsert(FILES, rev(1), private),
        Ok(IngestOutcome::Unchanged)
    );
    assert_eq!(
        reopened.upsert(FILES, rev(2), public),
        Ok(IngestOutcome::Applied)
    );
    assert_eq!(ids(&search(&reopened, text("plan"))), [10]);
}

#[test]
fn multiple_providers_are_searched_and_scoped() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(1), record(10, "Trip itinerary"))
        .unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Trip notes"))
        .unwrap();
    assert_eq!(ids(&search(&fx.core, text("trip"))), vec![10, 20]);

    let notes_only = fx
        .core
        .search(caller(), &ScopedQuery::only(text("trip"), [NOTES]))
        .unwrap();
    assert_eq!(ids(&notes_only), vec![20]);
    assert!(notes_only.objects.iter().all(|hit| hit.provider == NOTES));

    // An unregistered provider in scope contributes nothing and is not an error.
    let albert_only = fx
        .core
        .search(caller(), &ScopedQuery::only(text("trip"), [ALBERT]))
        .unwrap();
    assert!(albert_only.objects.is_empty());

    // Canonical source filter composes with the scope.
    let conflicting = fx
        .core
        .search(
            caller(),
            &ScopedQuery::only(
                SearchQuery {
                    source_app: Some(FILES),
                    ..text("trip")
                },
                [NOTES],
            ),
        )
        .unwrap();
    assert!(conflicting.objects.is_empty());
}

#[test]
fn provider_scope_trims_workspace_members_and_omits_empty_groups() {
    use nagi_search_core::{nagi_model::WorkspaceId, nagi_search::SearchService};

    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(1), record(10, "Trip map"))
        .unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Trip plan"))
        .unwrap();

    // Workspace membership is managed by the canonical metadata service.
    let mut metadata = SearchService::open(fx.metadata.clone(), fx.policy.clone()).unwrap();
    let mut shared = Workspace::new(WorkspaceId(1), "Trip");
    shared.visibility = VisibilityScope::Public;
    shared.objects = vec![ObjectId(10), ObjectId(20)];
    metadata.upsert_workspace(shared).unwrap();
    let mut notes_only = Workspace::new(WorkspaceId(2), "Trip journal");
    notes_only.visibility = VisibilityScope::Public;
    notes_only.objects = vec![ObjectId(20)];
    metadata.upsert_workspace(notes_only).unwrap();

    let core = fx.reopen().unwrap();
    let all = search(&core, text("trip"));
    assert_eq!(ids(&all), [10, 20]);
    assert_eq!(all.workspaces.len(), 2);
    assert_eq!(all.workspace_groups.len(), 2);
    assert_eq!(
        all.workspace_groups[0].object_ids,
        [ObjectId(10), ObjectId(20)]
    );
    assert_eq!(all.workspace_groups[1].object_ids, [ObjectId(20)]);

    let files = core
        .search(caller(), &ScopedQuery::only(text("trip"), [FILES]))
        .unwrap();
    assert_eq!(ids(&files), [10]);
    assert!(files.workspaces.is_empty());
    assert_eq!(files.workspace_groups.len(), 1);
    assert_eq!(files.workspace_groups[0].workspace_id, WorkspaceId(1));
    assert_eq!(files.workspace_groups[0].object_ids, [ObjectId(10)]);
    assert_eq!(search(&core, text("trip")), all);
}

#[test]
fn scope_is_applied_before_the_result_limit() {
    let mut fx = Fixture::new();
    for id in 1..=5 {
        fx.core
            .upsert(FILES, rev(1), record(id, &format!("alpha {id}")))
            .unwrap();
    }
    fx.core
        .upsert(NOTES, rev(1), record(100, "alpha notes"))
        .unwrap();
    let response = fx
        .core
        .search(
            caller(),
            &ScopedQuery::only(
                SearchQuery {
                    limit: 1,
                    sort: SearchSort::ObjectIdAscending,
                    ..text("alpha")
                },
                [NOTES],
            ),
        )
        .unwrap();
    assert_eq!(ids(&response), vec![100]);
}

#[test]
fn same_removal_retries_only_the_pending_ledger_write() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "Budget")).unwrap();
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();
    let remove = |core: &mut Core| core.remove(FILES, ObjectId(10), rev(2), 5_000);

    fx.ledger.set_fail_writes(true);
    for _ in 0..2 {
        assert_eq!(
            remove(&mut fx.core),
            Err(SearchCoreError::LedgerPersist(BackendError::Io))
        );
        assert!(fx.core.ledger_dirty());
        assert_eq!(fx.metadata.writes(), metadata_writes + 1);
        assert_eq!(fx.ledger.writes(), ledger_writes);
    }

    // The index already committed. Recovery must work even if it is now read-only.
    fx.metadata.set_fail_writes(true);
    fx.ledger.set_fail_writes(false);
    assert_eq!(remove(&mut fx.core), Ok(RemoveOutcome::AlreadyRemoved));
    assert!(!fx.core.ledger_dirty());
    let mut reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(FILES, ObjectId(10)), Some(rev(2)));
    assert!(search(&reopened, text("budget")).objects.is_empty());
    assert_eq!(remove(&mut reopened), Ok(RemoveOutcome::AlreadyRemoved));
    assert_eq!(fx.ledger.writes(), ledger_writes + 1);
}

#[test]
fn provider_cannot_touch_another_providers_object() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(1), record(10, "Owned by files"))
        .unwrap();
    assert_eq!(
        fx.core.upsert(NOTES, rev(9), record(10, "Hijack")),
        Err(SearchCoreError::ObjectOwnedByOtherProvider)
    );
    assert_eq!(
        fx.core.remove(NOTES, ObjectId(10), rev(9), 1),
        Err(SearchCoreError::UnknownObject)
    );
    assert_eq!(
        fx.core.remove(NOTES, ObjectId(999), rev(1), 1),
        Err(SearchCoreError::UnknownObject)
    );
    assert_eq!(fx.core.revision(NOTES, ObjectId(10)), None);
    assert_eq!(fx.core.revision(FILES, ObjectId(10)), Some(rev(1)));
    assert!(ids(&search(&fx.core, text("hijack"))).is_empty());
    assert_eq!(ids(&search(&fx.core, text("owned"))), vec![10]);
}

#[test]
fn unregistering_a_provider_does_not_release_its_object_ids_to_other_providers() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "Plan")).unwrap();
    assert_eq!(fx.core.unregister_provider(FILES, 100), Ok(1));

    let mut reopened = fx.reopen().unwrap();
    assert_eq!(
        reopened.upsert(NOTES, rev(9), record(10, "Other plan")),
        Err(SearchCoreError::ObjectOwnedByOtherProvider)
    );
    assert_eq!(
        reopened.remove(NOTES, ObjectId(10), rev(9), 200),
        Err(SearchCoreError::UnknownObject)
    );
    assert_eq!(reopened.revision(NOTES, ObjectId(10)), None);
    assert!(search(&reopened, text("plan")).objects.is_empty());

    // The rejected higher revision must not block the original owner's next update.
    reopened.register_provider(FILES).unwrap();
    assert_eq!(
        reopened.upsert(FILES, rev(2), record(10, "Restored plan")),
        Ok(IngestOutcome::Applied)
    );
    let response = search(&reopened, text("plan"));
    assert_eq!(ids(&response), [10]);
    assert_eq!(response.objects[0].provider, FILES);
    assert_eq!(response.objects[0].revision, rev(2));
}

#[test]
fn payload_source_claim_is_not_identity() {
    let mut fx = Fixture::new();
    let mut spoof = record(10, "Spoofed");
    spoof.source_app = Some(FILES);
    assert_eq!(
        fx.core.upsert(NOTES, rev(1), spoof),
        Err(SearchCoreError::SourceMismatch)
    );
    assert_eq!(fx.core.revision(FILES, ObjectId(10)), None);
    assert_eq!(fx.core.revision(NOTES, ObjectId(10)), None);

    // An absent claim is bound to the trusted provider identity.
    fx.core
        .upsert(NOTES, rev(1), record(11, "Unclaimed"))
        .unwrap();
    let response = search(&fx.core, text("unclaimed"));
    assert_eq!(response.objects[0].hit.record.source_app, Some(NOTES));
    assert_eq!(response.objects[0].provider, NOTES);
}

#[test]
fn retrying_provider_registration_persists_the_pending_ledger() {
    let mut fx = Fixture::new();
    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.register_provider(ALBERT),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    assert!(!fx
        .reopen()
        .unwrap()
        .registered_providers()
        .any(|id| id == ALBERT));
    assert_eq!(
        fx.core.register_provider(ALBERT),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );

    fx.ledger.set_fail_writes(false);
    assert_eq!(
        fx.core.register_provider(ALBERT),
        Err(SearchCoreError::ProviderAlreadyRegistered)
    );
    assert!(!fx.core.ledger_dirty());
    assert!(fx
        .reopen()
        .unwrap()
        .registered_providers()
        .any(|id| id == ALBERT));
}

#[test]
fn provider_authority_fails_closed_and_revocation_applies_immediately() {
    let mut fx = Fixture::new();
    let outsider = AppId(0x6666);
    assert_eq!(
        fx.core.register_provider(outsider),
        Err(SearchCoreError::ProviderNotAuthorized)
    );
    assert_eq!(
        fx.core.upsert(outsider, rev(1), record(1, "x")),
        Err(SearchCoreError::ProviderNotAuthorized)
    );
    // Authorized but never registered.
    assert_eq!(
        fx.core.upsert(ALBERT, rev(1), record(1, "x")),
        Err(SearchCoreError::UnknownProvider)
    );
    assert_eq!(
        fx.core.register_provider(FILES),
        Err(SearchCoreError::ProviderAlreadyRegistered)
    );

    fx.core
        .upsert(FILES, rev(1), record(10, "Before revoke"))
        .unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Other provider"))
        .unwrap();
    fx.authority.revoke(FILES);
    assert_eq!(
        fx.core.upsert(FILES, rev(2), record(10, "After revoke")),
        Err(SearchCoreError::ProviderNotAuthorized)
    );
    assert_eq!(
        fx.core.remove(FILES, ObjectId(10), rev(2), 1),
        Err(SearchCoreError::ProviderNotAuthorized)
    );
    assert_eq!(fx.core.revision(FILES, ObjectId(10)), Some(rev(1)));

    // Revocation blocks provider writes, but must not block administrative cleanup.
    assert_eq!(fx.core.unregister_provider(FILES, 2_000), Ok(1));
    let mut reopened = fx.reopen().unwrap();
    assert_eq!(reopened.registered_providers().collect::<Vec<_>>(), [NOTES]);
    assert_eq!(ids(&search(&reopened, SearchQuery::default())), [20]);
    assert_eq!(
        reopened
            .get(caller(), &ProviderScope::All, ObjectId(10))
            .unwrap(),
        None
    );
    assert_eq!(
        reopened.register_provider(FILES),
        Err(SearchCoreError::ProviderNotAuthorized)
    );
}

#[test]
fn deny_all_default_authority_rejects_registration() {
    let mut core = SearchCore::open(
        MemorySnapshotBackend::new(),
        MemorySnapshotBackend::new(),
        Policy::default(),
        nagi_search_core::DenyAllProviders,
    )
    .unwrap();
    assert_eq!(
        core.register_provider(FILES),
        Err(SearchCoreError::ProviderNotAuthorized)
    );
    assert_eq!(core.registered_providers().count(), 0);
}

#[test]
fn unregistering_a_provider_propagates_removal() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(1), record(10, "shared term a"))
        .unwrap();
    fx.core
        .upsert(FILES, rev(1), record(11, "shared term b"))
        .unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "shared term c"))
        .unwrap();
    fx.core.remove(FILES, ObjectId(11), rev(2), 1).unwrap();

    assert_eq!(fx.core.unregister_provider(FILES, 2_000).unwrap(), 1);
    assert_eq!(ids(&search(&fx.core, text("shared"))), vec![20]);
    assert_eq!(
        fx.core.registered_providers().collect::<Vec<_>>(),
        vec![NOTES]
    );
    assert_eq!(
        fx.core.upsert(FILES, rev(2), record(10, "again")),
        Err(SearchCoreError::UnknownProvider)
    );
    assert_eq!(
        fx.core.unregister_provider(FILES, 1),
        Err(SearchCoreError::UnknownProvider)
    );

    // Re-registration keeps tombstones, so stale replays stay rejected.
    fx.core.register_provider(FILES).unwrap();
    assert_eq!(
        fx.core.upsert(FILES, rev(1), record(10, "shared term a")),
        Err(SearchCoreError::RevisionConflict)
    );
    fx.core
        .upsert(FILES, rev(2), record(10, "shared term a2"))
        .unwrap();
    assert_eq!(ids(&search(&fx.core, text("shared"))), vec![10, 20]);
}

#[test]
fn unregister_retries_only_remaining_objects_after_partial_index_failure() {
    use nagi_search_core::nagi_search::SnapshotBackend;

    struct FailSecondWrite {
        inner: MemorySnapshotBackend,
        attempts: usize,
    }

    impl SnapshotBackend for FailSecondWrite {
        fn load_snapshot(&mut self) -> Result<Option<Vec<u8>>, BackendError> {
            self.inner.load_snapshot()
        }

        fn write_snapshot(&mut self, bytes: &[u8]) -> Result<(), BackendError> {
            self.attempts += 1;
            if self.attempts == 2 {
                return Err(BackendError::Io);
            }
            self.inner.write_snapshot(bytes)
        }
    }

    let mut fx = Fixture::new();
    for (provider, id) in [(FILES, 10), (FILES, 11), (NOTES, 20)] {
        fx.core
            .upsert(provider, rev(1), record(id, "Plan"))
            .unwrap();
    }
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();
    let mut core = SearchCore::open(
        FailSecondWrite {
            inner: fx.metadata.clone(),
            attempts: 0,
        },
        fx.ledger.clone(),
        fx.policy.clone(),
        fx.authority.clone(),
    )
    .unwrap();

    assert_eq!(
        core.unregister_provider(FILES, 100),
        Err(SearchCoreError::Index(MetadataStoreError::Backend(
            BackendError::Io
        )))
    );
    assert!(core.ledger_dirty());
    assert_eq!(fx.metadata.writes(), metadata_writes + 1);
    assert_eq!(fx.ledger.writes(), ledger_writes);
    let remaining = core
        .search(caller(), &ScopedQuery::only(text("plan"), [FILES]))
        .unwrap();
    assert_eq!(remaining.objects.len(), 1);

    assert_eq!(core.unregister_provider(FILES, 200), Ok(1));
    assert!(!core.ledger_dirty());
    assert_eq!(fx.metadata.writes(), metadata_writes + 2);
    assert_eq!(fx.ledger.writes(), ledger_writes + 1);
    let mut reopened = fx.reopen().unwrap();
    assert_eq!(reopened.registered_providers().collect::<Vec<_>>(), [NOTES]);
    // Restore the scope so a missing tombstone cannot hide behind unregistration.
    reopened.register_provider(FILES).unwrap();
    for id in [10, 11] {
        assert_eq!(
            reopened.upsert(FILES, rev(1), record(id, "Plan")),
            Err(SearchCoreError::RevisionConflict)
        );
    }
    assert_eq!(ids(&search(&reopened, text("plan"))), [20]);
}

#[test]
fn result_count_is_bounded() {
    let mut fx = Fixture::new();
    for id in 1..=5 {
        fx.core
            .upsert(FILES, rev(1), record(id, &format!("item {id}")))
            .unwrap();
    }
    let limited = search(
        &fx.core,
        SearchQuery {
            limit: 2,
            sort: SearchSort::ObjectIdAscending,
            ..text("item")
        },
    );
    assert_eq!(ids(&limited), vec![1, 2]);
    let zero = search(
        &fx.core,
        SearchQuery {
            limit: 0,
            ..text("item")
        },
    );
    assert!(zero.objects.is_empty());
    assert_eq!(
        fx.core.search(
            caller(),
            &ScopedQuery::all(SearchQuery {
                limit: MAX_SEARCH_RESULTS + 1,
                ..text("item")
            })
        ),
        Err(SearchCoreError::Search(SearchError::InvalidModel(
            ModelError::SearchLimitExceeded
        )))
    );
}

#[test]
fn ordering_and_ties_are_deterministic() {
    let mut fx = Fixture::new();
    // Equal relevance (title prefix) and modified time: ObjectId breaks ties.
    fx.core
        .upsert(NOTES, rev(1), record(30, "Report b"))
        .unwrap();
    fx.core
        .upsert(FILES, rev(1), record(12, "Report a"))
        .unwrap();
    let mut newer = record(40, "Report c");
    newer.modified_at = Some(9_000);
    fx.core.upsert(FILES, rev(1), newer).unwrap();
    fx.core.upsert(FILES, rev(1), record(50, "report")).unwrap();

    let first = search(&fx.core, text("report"));
    // Exact title first, then newer modified, then ascending ObjectId.
    assert_eq!(ids(&first), vec![50, 40, 12, 30]);
    for _ in 0..10 {
        assert_eq!(search(&fx.core, text("report")), first);
    }
}

#[test]
fn empty_index_and_empty_query_behavior() {
    let mut fx = Fixture::new();
    assert!(search(&fx.core, text("anything")).objects.is_empty());
    assert!(search(&fx.core, SearchQuery::default()).objects.is_empty());

    fx.core.upsert(FILES, rev(1), record(1, "one")).unwrap();
    fx.core.upsert(NOTES, rev(1), record(2, "two")).unwrap();
    // No text: a filter-only query lists every visible in-scope object.
    assert_eq!(ids(&search(&fx.core, SearchQuery::default())).len(), 2);
    // Blank text is rejected rather than silently matching everything.
    assert_eq!(
        fx.core.search(caller(), &ScopedQuery::all(text("   "))),
        Err(SearchCoreError::Search(SearchError::InvalidModel(
            ModelError::EmptyTextQuery
        )))
    );
}

#[test]
fn malformed_and_oversized_records_are_rejected_without_side_effects() {
    let mut fx = Fixture::new();
    let cases = [
        (record(1, "   "), ModelError::EmptyTitle),
        (record(1, &"t".repeat(1025)), ModelError::TitleTooLong),
        (
            {
                let mut r = record(1, "tags");
                r.tags = (0..129).map(|i| format!("tag{i}")).collect();
                r
            },
            ModelError::TooManyTags,
        ),
        (
            {
                let mut r = record(1, "attr");
                r.attributes.insert("k".into(), "v".repeat(4097));
                r
            },
            ModelError::AttributeTooLong,
        ),
    ];
    for (bad, error) in cases {
        assert_eq!(
            fx.core.upsert(FILES, rev(1), bad),
            Err(SearchCoreError::InvalidRecord(error))
        );
    }
    let mut tombstoned = record(1, "tomb");
    tombstoned.tombstoned_at = Some(1);
    assert_eq!(
        fx.core.upsert(FILES, rev(1), tombstoned),
        Err(SearchCoreError::TombstonedInput)
    );
    assert_eq!(fx.core.revision(FILES, ObjectId(1)), None);
    assert!(search(&fx.core, SearchQuery::default()).objects.is_empty());
}

#[test]
fn provider_capacity_rejection_preserves_registration_and_freed_slots_are_reusable() {
    let mut fx = Fixture::new();
    let mut expected = BTreeSet::from([FILES, NOTES]);
    for id in 1..=MAX_PROVIDERS - expected.len() {
        let provider = AppId(id as u64);
        fx.authority.allowed.borrow_mut().insert(provider);
        fx.core.register_provider(provider).unwrap();
        expected.insert(provider);
    }
    assert_eq!(fx.core.registered_providers().count(), MAX_PROVIDERS);
    let writes = fx.ledger.writes();

    // ALBERT is authorized but has not yet registered.
    assert_eq!(
        fx.core.register_provider(ALBERT),
        Err(SearchCoreError::ProviderCapacity)
    );
    assert!(!fx.core.ledger_dirty());
    assert_eq!(fx.ledger.writes(), writes);
    assert_eq!(
        fx.core.registered_providers().collect::<BTreeSet<_>>(),
        expected
    );

    let mut reopened = fx.reopen().unwrap();
    assert_eq!(
        reopened.registered_providers().collect::<BTreeSet<_>>(),
        expected
    );
    reopened.unregister_provider(FILES, 1_000).unwrap();
    reopened.register_provider(ALBERT).unwrap();
    expected.remove(&FILES);
    expected.insert(ALBERT);
    let replaced = fx.reopen().unwrap();
    assert_eq!(
        replaced.registered_providers().collect::<BTreeSet<_>>(),
        expected
    );
}

#[test]
fn invalid_provider_scopes_are_rejected() {
    let fx = Fixture::new();
    assert_eq!(
        fx.core
            .search(caller(), &ScopedQuery::only(text("a"), std::iter::empty())),
        Err(SearchCoreError::EmptyProviderScope)
    );
    let too_many = (0..=MAX_PROVIDERS as u64).map(AppId);
    assert_eq!(
        fx.core
            .search(caller(), &ScopedQuery::only(text("a"), too_many)),
        Err(SearchCoreError::ProviderScopeTooLarge)
    );
}

#[test]
fn scope_limit_counts_distinct_ids_before_filtering_unregistered_providers() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "Plan")).unwrap();
    fx.core.upsert(NOTES, rev(1), record(20, "Plan")).unwrap();

    // The repeated FILES ID does not consume another slot.
    let unknown = (1..MAX_PROVIDERS as u64).map(|n| AppId(ALBERT.0 + n));
    let at_limit = ScopedQuery::only(text("plan"), unknown.clone().chain([FILES, FILES]));
    assert_eq!(ids(&fx.core.search(caller(), &at_limit).unwrap()), [10]);
    assert!(fx
        .core
        .get(caller(), &at_limit.providers, ObjectId(10))
        .unwrap()
        .is_some());
    assert_eq!(
        fx.core.get(caller(), &at_limit.providers, ObjectId(20)),
        Ok(None)
    );

    // ALBERT is unregistered, but still counts toward the requested scope.
    let over_limit = ScopedQuery::only(text("plan"), unknown.chain([FILES, ALBERT]));
    assert_eq!(
        fx.core.search(caller(), &over_limit),
        Err(SearchCoreError::ProviderScopeTooLarge)
    );
    assert_eq!(
        fx.core.get(caller(), &over_limit.providers, ObjectId(10)),
        Err(SearchCoreError::ProviderScopeTooLarge)
    );
}

fn populate_with_denied(core: &mut Core, include_denied: bool) {
    core.upsert(FILES, rev(1), record(10, "Project alpha"))
        .unwrap();
    core.upsert(NOTES, rev(1), record(20, "Project beta"))
        .unwrap();
    if include_denied {
        // Matches the query through title, tag and attribute.
        let mut secret = record(15, "Project alpha secret");
        secret.tags = vec!["project".into()];
        secret.attributes.insert("project".into(), "alpha".into());
        secret.modified_at = Some(99_999);
        core.upsert(FILES, rev(1), secret).unwrap();
        // Private visibility: denied by policy without a deny-list entry.
        let mut private = record(16, "Project private");
        private.visibility = VisibilityScope::Private;
        core.upsert(NOTES, rev(1), private).unwrap();
        // Readable only by its own source app, not by CALLER.
        let mut app_only = record(17, "Project app-only");
        app_only.visibility = VisibilityScope::SourceApplication;
        core.upsert(NOTES, rev(1), app_only).unwrap();
    }
}

#[test]
fn unauthorized_documents_do_not_leak_through_results_counts_or_rationale() {
    let mut with_denied = Fixture::new();
    with_denied.policy.deny(15);
    populate_with_denied(&mut with_denied.core, true);
    let mut without = Fixture::new();
    populate_with_denied(&mut without.core, false);

    let queries = [
        text("project"),
        text("alpha"),
        text("secret"),
        SearchQuery::default(),
        SearchQuery {
            tags_any: vec!["project".into()],
            ..SearchQuery::default()
        },
        SearchQuery {
            limit: 1,
            sort: SearchSort::ModifiedNewest,
            ..SearchQuery::default()
        },
    ];
    for query in queries {
        for scope in [
            ProviderScope::All,
            ProviderScope::only([FILES]),
            ProviderScope::only([NOTES]),
        ] {
            let scoped = ScopedQuery {
                query: query.clone(),
                providers: scope,
            };
            let observed = with_denied.core.search(caller(), &scoped).unwrap();
            let baseline = without.core.search(caller(), &scoped).unwrap();
            assert_eq!(
                observed, baseline,
                "denied content changed output for {scoped:?}"
            );
        }
    }
    for hidden in [15, 16, 17] {
        assert_eq!(
            with_denied
                .core
                .get(caller(), &ProviderScope::All, ObjectId(hidden))
                .unwrap(),
            None
        );
    }
    // The owning application itself may read its SourceApplication record.
    let own = with_denied
        .core
        .get(
            AccessContext::for_application(NOTES, AppSessionId(2)),
            &ProviderScope::All,
            ObjectId(17),
        )
        .unwrap()
        .expect("source application can read its own record");
    assert_eq!(own.provider, NOTES);
}

#[test]
fn updated_source_visibility_remains_effective_after_reopen() {
    let mut fx = Fixture::new();
    let object = ObjectId(20);
    let mut note = record(20, "Project notes");
    fx.core
        .upsert(FILES, rev(1), record(10, "Project files"))
        .unwrap();
    fx.core.upsert(NOTES, rev(1), note.clone()).unwrap();
    assert_eq!(ids(&search(&fx.core, text("notes"))), vec![20]);
    assert!(fx
        .core
        .get(caller(), &ProviderScope::All, object)
        .unwrap()
        .is_some());

    note.visibility = VisibilityScope::SourceApplication;
    fx.core.upsert(NOTES, rev(2), note).unwrap();

    let reopened = fx.reopen().unwrap();
    let source = AccessContext::for_application(NOTES, AppSessionId(2));
    for core in [&fx.core, &reopened] {
        assert_eq!(ids(&search(core, text("project"))), vec![10]);
        assert_eq!(
            core.get(caller(), &ProviderScope::All, object).unwrap(),
            None
        );
        let own = core
            .get(source, &ProviderScope::All, object)
            .unwrap()
            .expect("source application retains access");
        assert_eq!((own.provider, own.revision), (NOTES, rev(2)));
    }
}

#[test]
fn out_of_scope_providers_do_not_leak() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(1), record(10, "Shared title"))
        .unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Shared title"))
        .unwrap();
    assert_eq!(
        fx.core
            .get(caller(), &ProviderScope::only([NOTES]), ObjectId(10))
            .unwrap(),
        None
    );
    let hit = fx
        .core
        .get(caller(), &ProviderScope::only([FILES]), ObjectId(10))
        .unwrap()
        .unwrap();
    assert_eq!((hit.provider, hit.revision), (FILES, rev(1)));
    let scoped = fx
        .core
        .search(caller(), &ScopedQuery::only(text("shared"), [NOTES]))
        .unwrap();
    assert_eq!(ids(&scoped), vec![20]);
    assert!(scoped.workspaces.is_empty());
}

#[test]
fn replay_after_reopen_distinguishes_tag_and_attribute_boundaries() {
    let mut fx = Fixture::new();
    let mut original = record(10, "Plan");
    original.tags = ["a".into(), "bc".into()].into_iter().collect();
    original.attributes.insert("ab".into(), "c".into());
    fx.core.upsert(FILES, rev(4), original.clone()).unwrap();
    let before = search(&fx.core, text("plan"));
    assert_eq!(ids(&before), [10]);
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();

    // Each pair still concatenates to "abc". Only the field boundaries change.
    let mut split_tags = original.clone();
    split_tags.tags = ["ab".into(), "c".into()].into_iter().collect();
    let mut split_attribute = original.clone();
    split_attribute.attributes.clear();
    split_attribute.attributes.insert("a".into(), "bc".into());

    let mut reopened = fx.reopen().unwrap();
    for changed in [split_tags, split_attribute] {
        assert_eq!(
            reopened.upsert(FILES, rev(4), changed),
            Err(SearchCoreError::RevisionConflict)
        );
    }
    assert_eq!(
        reopened.upsert(FILES, rev(4), original),
        Ok(IngestOutcome::Unchanged)
    );
    assert_eq!(search(&reopened, text("plan")), before);
    assert_eq!(fx.metadata.writes(), metadata_writes);
    assert_eq!(fx.ledger.writes(), ledger_writes);
}

#[test]
fn ledger_survives_reopen_and_keeps_rejecting_stale_updates() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(4), record(10, "Durable"))
        .unwrap();
    fx.core.upsert(NOTES, rev(2), record(20, "Gone")).unwrap();
    fx.core.remove(NOTES, ObjectId(20), rev(3), 7).unwrap();
    let before = search(&fx.core, SearchQuery::default());

    let mut reopened = fx.reopen().unwrap();
    assert_eq!(search(&reopened, SearchQuery::default()), before);
    assert_eq!(
        reopened.registered_providers().collect::<Vec<_>>(),
        vec![FILES, NOTES]
    );
    assert_eq!(reopened.revision(FILES, ObjectId(10)), Some(rev(4)));
    assert_eq!(
        reopened.upsert(FILES, rev(3), record(10, "Stale")),
        Err(SearchCoreError::StaleRevision)
    );
    assert_eq!(
        reopened.upsert(NOTES, rev(2), record(20, "Gone")),
        Err(SearchCoreError::StaleRevision)
    );
    assert_eq!(
        reopened
            .upsert(FILES, rev(4), record(10, "Durable"))
            .unwrap(),
        IngestOutcome::Unchanged
    );
}

#[test]
fn reopen_withholds_a_new_record_until_its_first_ledger_entry_is_committed() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Trip notes"))
        .unwrap();
    let baseline = search(&fx.core, text("trip"));
    assert_eq!(ids(&baseline), [20]);

    let pending = record(10, "Trip map");
    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.upsert(FILES, rev(1), pending.clone()),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    assert_eq!(ids(&search(&fx.core, text("trip"))), [10, 20]);

    // Reopen from the two persisted snapshots before the dirty ledger is retried.
    fx.ledger.set_fail_writes(false);
    let mut reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(FILES, ObjectId(10)), None);
    assert_eq!(search(&reopened, text("trip")), baseline);
    assert_eq!(
        reopened
            .get(caller(), &ProviderScope::All, ObjectId(10))
            .unwrap(),
        None
    );

    assert_eq!(
        reopened.upsert(FILES, rev(1), pending),
        Ok(IngestOutcome::Applied)
    );
    let recovered = fx.reopen().unwrap();
    assert_eq!(ids(&search(&recovered, text("trip"))), [10, 20]);
    let hit = recovered
        .get(caller(), &ProviderScope::All, ObjectId(10))
        .unwrap()
        .unwrap();
    assert_eq!((hit.provider, hit.revision), (FILES, rev(1)));
}

#[test]
fn unsupported_ledger_version_is_rejected_not_reinterpreted() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "x")).unwrap();
    let mut bytes = fx.ledger.snapshot().unwrap();
    assert_eq!(&bytes[..4], &LEDGER_MAGIC);
    bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
    reseal(&mut bytes);
    fx.ledger.set_snapshot(Some(bytes));
    assert_eq!(
        fx.reopen().err(),
        Some(SearchCoreError::Ledger(LedgerError::UnsupportedVersion(2)))
    );
}

#[test]
fn ledger_rejects_duplicate_and_descending_ids_even_with_valid_checksums() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "First")).unwrap();
    fx.core.upsert(FILES, rev(1), record(20, "Second")).unwrap();
    let valid = fx.ledger.snapshot().unwrap();
    assert!(fx.reopen().is_ok());

    // Ledger v1 has an 8-byte header and a u32 count before each table.
    // Move whole entries so each fingerprint stays with its object.
    let providers = 8 + 4;
    let entries = providers + 2 * 8 + 4;
    let entry_size = 8 + 8 + 8 + 1 + 8;
    for (table, start, width) in [("provider", providers, 8), ("object", entries, entry_size)] {
        let mut duplicate = valid.clone();
        duplicate.copy_within(start..start + width, start + width);
        let mut descending = valid.clone();
        descending[start..start + 2 * width].rotate_left(width);

        for (order, mut bytes) in [("duplicate", duplicate), ("descending", descending)] {
            reseal(&mut bytes);
            fx.ledger.set_snapshot(Some(bytes));
            assert_eq!(
                fx.reopen().err(),
                Some(SearchCoreError::Ledger(LedgerError::Corrupt)),
                "{order} {table} IDs"
            );
        }
    }
}

#[test]
fn corrupt_ledger_snapshots_are_rejected() {
    let mut fx = Fixture::new();
    fx.core.upsert(FILES, rev(1), record(10, "x")).unwrap();
    fx.core.remove(FILES, ObjectId(10), rev(2), 1).unwrap();
    let valid = fx.ledger.snapshot().unwrap();
    let flags_offset = valid.len() - 8 - 8 - 1;
    let revision_offset = flags_offset - 8;

    let mut flipped = valid.clone();
    flipped[valid.len() - 9] ^= 0x01;
    let mut trailing = valid.clone();
    trailing.push(0);
    let mut bad_magic = valid.clone();
    bad_magic[0] = b'X';
    reseal(&mut bad_magic);
    let mut bad_flags = valid.clone();
    bad_flags[flags_offset] |= 0x80;
    reseal(&mut bad_flags);
    let mut zero_revision = valid.clone();
    zero_revision[revision_offset..flags_offset].copy_from_slice(&0u64.to_le_bytes());
    reseal(&mut zero_revision);
    let mut bad_reserved = valid.clone();
    bad_reserved[6] = 1;
    reseal(&mut bad_reserved);
    let mut resealed_trailing = valid.clone();
    let body_end = valid.len() - 8;
    resealed_trailing.insert(body_end, 0);
    reseal(&mut resealed_trailing);

    let cases: Vec<(Vec<u8>, LedgerError)> = vec![
        (Vec::new(), LedgerError::Corrupt),
        (valid[..5].to_vec(), LedgerError::Corrupt),
        (valid[..valid.len() - 1].to_vec(), LedgerError::Corrupt),
        (flipped, LedgerError::Corrupt),
        (trailing, LedgerError::Corrupt),
        (bad_magic, LedgerError::Corrupt),
        (bad_flags, LedgerError::Corrupt),
        (zero_revision, LedgerError::Corrupt),
        (bad_reserved, LedgerError::Corrupt),
        (resealed_trailing, LedgerError::Corrupt),
        (
            vec![0u8; MAX_LEDGER_SNAPSHOT_BYTES + 1],
            LedgerError::TooLarge,
        ),
    ];
    for (bytes, error) in cases {
        fx.ledger.set_snapshot(Some(bytes));
        assert_eq!(fx.reopen().err(), Some(SearchCoreError::Ledger(error)));
    }
    fx.ledger.set_snapshot(Some(valid));
    assert!(fx.reopen().is_ok());
}

#[test]
fn full_ledger_rejects_new_ids_but_allows_owned_tombstone_revival() {
    use nagi_search_core::MAX_LEDGER_ENTRIES;

    let fx = Fixture::new();
    // Fill all but one slot in a single v1 snapshot. Persisting the entire
    // ledger after each individual insertion would make setup quadratic.
    let mut bytes = fx.ledger.snapshot().unwrap();
    bytes.truncate(bytes.len() - 4 - 8); // Drop the empty entry count and checksum.
    let limit = MAX_LEDGER_ENTRIES as u64;
    bytes.extend_from_slice(&((limit - 1) as u32).to_le_bytes());
    for id in 1..limit {
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.extend_from_slice(&FILES.0.to_le_bytes());
        bytes.extend_from_slice(&1u64.to_le_bytes()); // Revision
        bytes.push(1); // Removed
        bytes.extend_from_slice(&0u64.to_le_bytes()); // Unused tombstone fingerprint
    }
    bytes.extend_from_slice(&fnv1a(&bytes).to_le_bytes());
    fx.ledger.set_snapshot(Some(bytes));

    let mut core = fx.reopen().unwrap();
    assert_eq!(
        core.upsert(NOTES, rev(1), record(limit, "Last slot")),
        Ok(IngestOutcome::Applied)
    );
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();
    assert_eq!(
        core.upsert(NOTES, rev(1), record(limit + 1, "Overflow")),
        Err(SearchCoreError::LedgerCapacity)
    );
    assert!(!core.ledger_dirty());
    assert_eq!(fx.metadata.writes(), metadata_writes);
    assert_eq!(fx.ledger.writes(), ledger_writes);

    assert_eq!(
        core.upsert(FILES, rev(2), record(1, "Revived")),
        Ok(IngestOutcome::Applied)
    );
    let reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(NOTES, ObjectId(limit + 1)), None);
    assert_eq!(ids(&search(&reopened, text("last"))), [limit]);
    assert_eq!(ids(&search(&reopened, text("revived"))), [1]);
}

#[test]
fn ledger_persist_failure_is_reported_truthfully_and_recoverable() {
    let mut fx = Fixture::new();
    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.upsert(FILES, rev(1), record(10, "Committed")),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    // The canonical index did commit; the error does not pretend otherwise.
    assert!(fx.core.ledger_dirty());
    assert_eq!(ids(&search(&fx.core, text("committed"))), vec![10]);
    // Retrying while storage is still failing keeps reporting the failure.
    assert_eq!(
        fx.core.upsert(FILES, rev(1), record(10, "Committed")),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );

    fx.ledger.set_fail_writes(false);
    assert_eq!(
        fx.core
            .upsert(FILES, rev(1), record(10, "Committed"))
            .unwrap(),
        IngestOutcome::Unchanged
    );
    assert!(!fx.core.ledger_dirty());
    let reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(FILES, ObjectId(10)), Some(rev(1)));
}

#[test]
fn old_revision_replay_rejects_index_and_ledger_mismatch_after_reopen() {
    let mut fx = Fixture::new();
    let object = ObjectId(10);
    let old = record(10, "Draft");
    let new = record(10, "Final");
    fx.core.upsert(FILES, rev(1), old.clone()).unwrap();
    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.upsert(FILES, rev(2), new.clone()),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    fx.ledger.set_fail_writes(false);
    let mut reopened = fx.reopen().unwrap();
    let index = fx.metadata.snapshot();
    let ledger = fx.ledger.snapshot();
    let writes = (fx.metadata.writes(), fx.ledger.writes());
    assert_eq!(reopened.revision(FILES, object), Some(rev(1)));
    assert_eq!(
        reopened.upsert(FILES, rev(1), old),
        Err(SearchCoreError::RevisionConflict)
    );
    assert_eq!(fx.metadata.snapshot(), index);
    assert_eq!(fx.ledger.snapshot(), ledger);
    assert_eq!((fx.metadata.writes(), fx.ledger.writes()), writes);
    assert_eq!(
        reopened.get(caller(), &ProviderScope::All, object).unwrap(),
        None
    );
    assert!(ids(&search(&reopened, text("draft"))).is_empty());
    assert!(ids(&search(&reopened, text("final"))).is_empty());

    assert_eq!(
        reopened.upsert(FILES, rev(2), new.clone()),
        Ok(IngestOutcome::Applied)
    );
    let mut recovered = fx.reopen().unwrap();
    assert_eq!(ids(&search(&recovered, text("final"))), vec![10]);
    assert!(ids(&search(&recovered, text("draft"))).is_empty());
    let hit = recovered
        .get(caller(), &ProviderScope::All, object)
        .unwrap()
        .unwrap();
    assert_eq!((hit.provider, hit.revision), (FILES, rev(2)));
    assert_eq!(hit.hit.record.title, "Final");

    // An authorized publisher can replay its write even when read policy denies it.
    fx.policy.deny(10);
    let writes = (fx.metadata.writes(), fx.ledger.writes());
    assert_eq!(
        recovered.upsert(FILES, rev(2), new),
        Ok(IngestOutcome::Unchanged)
    );
    assert_eq!((fx.metadata.writes(), fx.ledger.writes()), writes);
    assert_eq!(
        recovered
            .get(caller(), &ProviderScope::All, object)
            .unwrap(),
        None
    );
}

#[test]
fn unregister_ledger_failure_keeps_removals_through_explicit_recovery() {
    let mut fx = Fixture::new();
    let removed = [(10, rev(1), "shared term a"), (11, rev(2), "shared term b")];
    for (id, revision, title) in removed {
        fx.core.upsert(FILES, revision, record(id, title)).unwrap();
    }
    fx.core
        .upsert(NOTES, rev(1), record(20, "shared term c"))
        .unwrap();
    assert_eq!(ids(&search(&fx.core, text("shared"))), vec![10, 11, 20]);

    let persisted_before = fx.ledger.snapshot();
    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.unregister_provider(FILES, 2_000),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    assert!(fx.core.ledger_dirty());
    assert_eq!(fx.ledger.snapshot(), persisted_before);
    assert_eq!(
        fx.core.registered_providers().collect::<Vec<_>>(),
        vec![NOTES]
    );
    assert_eq!(ids(&search(&fx.core, text("shared"))), vec![20]);

    let metadata_after_removal = fx.metadata.snapshot();
    assert_eq!(
        fx.core.unregister_provider(FILES, 3_000),
        Err(SearchCoreError::UnknownProvider)
    );
    assert_eq!(
        fx.core.persist_ledger(),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    assert!(fx.core.ledger_dirty());
    assert_eq!(fx.metadata.snapshot(), metadata_after_removal);
    assert_eq!(fx.ledger.snapshot(), persisted_before);

    fx.ledger.set_fail_writes(false);
    fx.core.persist_ledger().unwrap();
    assert!(!fx.core.ledger_dirty());
    let mut reopened = fx.reopen().unwrap();
    assert_eq!(
        reopened.registered_providers().collect::<Vec<_>>(),
        vec![NOTES]
    );
    assert_eq!(ids(&search(&reopened, text("shared"))), vec![20]);

    reopened.register_provider(FILES).unwrap();
    for (id, revision, title) in removed {
        assert_eq!(reopened.revision(FILES, ObjectId(id)), Some(revision));
        assert_eq!(
            reopened.upsert(FILES, revision, record(id, title)),
            Err(SearchCoreError::RevisionConflict)
        );
    }
    assert_eq!(ids(&search(&reopened, text("shared"))), vec![20]);
}

#[test]
fn unrelated_write_persists_pending_tombstone_after_remove_ledger_failure() {
    let mut fx = Fixture::new();
    let removed_id = ObjectId(10);
    let retained_id = ObjectId(20);
    fx.core
        .upsert(FILES, rev(1), record(10, "Shared budget"))
        .unwrap();
    fx.core
        .upsert(NOTES, rev(1), record(20, "Shared notes"))
        .unwrap();
    let persisted_before = fx.ledger.snapshot();

    fx.ledger.set_fail_writes(true);
    assert_eq!(
        fx.core.remove(FILES, removed_id, rev(2), 5_000),
        Err(SearchCoreError::LedgerPersist(BackendError::Io))
    );
    assert!(fx.core.ledger_dirty());
    assert_eq!(fx.ledger.snapshot(), persisted_before);
    assert_eq!(fx.core.revision(FILES, removed_id), Some(rev(2)));
    assert_eq!(ids(&search(&fx.core, text("shared"))), vec![20]);

    fx.ledger.set_fail_writes(false);
    assert_eq!(
        fx.core
            .upsert(NOTES, rev(2), record(20, "Updated notes"))
            .unwrap(),
        IngestOutcome::Applied
    );
    assert!(!fx.core.ledger_dirty());

    let reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(FILES, removed_id), Some(rev(2)));
    assert_eq!(reopened.revision(NOTES, retained_id), Some(rev(2)));
    assert!(ids(&search(&reopened, text("shared"))).is_empty());
    assert_eq!(ids(&search(&reopened, text("updated"))), vec![20]);
}

#[test]
fn index_failure_leaves_ledger_unchanged() {
    let mut fx = Fixture::new();
    fx.metadata.set_fail_writes(true);
    assert_eq!(
        fx.core.upsert(FILES, rev(1), record(10, "Lost")),
        Err(SearchCoreError::Index(MetadataStoreError::Backend(
            BackendError::Io
        )))
    );
    assert_eq!(fx.core.revision(FILES, ObjectId(10)), None);
    assert!(search(&fx.core, text("lost")).objects.is_empty());
    fx.metadata.set_fail_writes(false);
    assert_eq!(
        fx.core.upsert(FILES, rev(1), record(10, "Lost")).unwrap(),
        IngestOutcome::Applied
    );
}

#[test]
fn failed_index_remove_preserves_visible_revision_until_retry() {
    let mut fx = Fixture::new();
    let object_id = ObjectId(10);
    fx.core.upsert(FILES, rev(1), record(10, "Budget")).unwrap();
    let metadata_before = fx.metadata.snapshot();
    let ledger_before = fx.ledger.snapshot();

    fx.metadata.set_fail_writes(true);
    assert_eq!(
        fx.core.remove(FILES, object_id, rev(2), 5_000),
        Err(SearchCoreError::Index(MetadataStoreError::Backend(
            BackendError::Io
        )))
    );
    assert_eq!(fx.core.revision(FILES, object_id), Some(rev(1)));
    assert_eq!(ids(&search(&fx.core, text("budget"))), vec![10]);
    assert_eq!(fx.metadata.snapshot(), metadata_before);
    assert_eq!(fx.ledger.snapshot(), ledger_before);
    assert!(!fx.core.ledger_dirty());

    fx.metadata.set_fail_writes(false);
    assert_eq!(
        fx.core.remove(FILES, object_id, rev(2), 5_000).unwrap(),
        RemoveOutcome::Removed
    );
    let reopened = fx.reopen().unwrap();
    assert_eq!(reopened.revision(FILES, object_id), Some(rev(2)));
    assert!(ids(&search(&reopened, text("budget"))).is_empty());
}

#[test]
fn ledger_load_failure_is_reported_on_open() {
    let fx = Fixture::new();
    fx.ledger.set_fail_loads(true);
    assert_eq!(
        fx.reopen().err(),
        Some(SearchCoreError::LedgerLoad(BackendError::Io))
    );
}

#[test]
fn metadata_load_failure_preserves_both_snapshots_for_retry() {
    let mut fx = Fixture::new();
    fx.core
        .upsert(FILES, rev(7), record(10, "Work plan"))
        .unwrap();
    let before = search(&fx.core, text("plan"));
    assert_eq!(ids(&before), [10]);
    let metadata_writes = fx.metadata.writes();
    let ledger_writes = fx.ledger.writes();

    fx.metadata.set_fail_loads(true);
    assert_eq!(
        fx.reopen().err(),
        Some(SearchCoreError::Index(MetadataStoreError::Backend(
            BackendError::Io
        )))
    );
    fx.metadata.set_fail_loads(false);

    let reopened = fx.reopen().unwrap();
    assert_eq!(search(&reopened, text("plan")), before);
    assert_eq!(fx.metadata.writes(), metadata_writes);
    assert_eq!(fx.ledger.writes(), ledger_writes);
}

fn scripted_run() -> (Vec<u8>, Vec<ScopedSearchResponse>) {
    let mut fx = Fixture::new();
    for id in 0..40u64 {
        let provider = if id % 2 == 0 { FILES } else { NOTES };
        let mut r = record(1_000 - id, &format!("doc {} {}", id % 7, id));
        r.modified_at = Some((id % 5) as i64);
        r.tags = vec![format!("t{}", id % 3)];
        fx.core.upsert(provider, rev(1), r).unwrap();
    }
    for id in (0..40u64).step_by(6) {
        let provider = if id % 2 == 0 { FILES } else { NOTES };
        fx.core
            .remove(provider, ObjectId(1_000 - id), rev(2), 50)
            .unwrap();
    }
    let queries = [
        text("doc 3"),
        SearchQuery {
            tags_any: vec!["t1".into()],
            sort: SearchSort::ModifiedNewest,
            ..SearchQuery::default()
        },
        SearchQuery {
            limit: 5,
            sort: SearchSort::TitleAscending,
            ..SearchQuery::default()
        },
    ];
    let mut responses = Vec::new();
    for query in queries {
        for providers in [ProviderScope::All, ProviderScope::only([NOTES])] {
            let scoped = ScopedQuery {
                query: query.clone(),
                providers,
            };
            responses.push(fx.core.search(caller(), &scoped).unwrap());
        }
    }
    (fx.ledger.snapshot().unwrap(), responses)
}

#[test]
fn independent_runs_are_bit_for_bit_deterministic() {
    let first = scripted_run();
    for _ in 0..3 {
        assert_eq!(scripted_run(), first);
    }
    assert!(first.1.iter().any(|response| !response.objects.is_empty()));
}

#[test]
fn temporal_and_metadata_filters_work_through_the_provider_boundary() {
    let mut fx = Fixture::new();
    for (id, provider, modified, kind) in [
        (1, FILES, 100, ObjectKind::File),
        (2, FILES, 200, ObjectKind::File),
        (3, NOTES, 200, ObjectKind::Note),
        (4, NOTES, 300, ObjectKind::Note),
    ] {
        let mut r = record(id, &format!("entry {id}"));
        r.modified_at = Some(modified);
        r.kind = kind;
        fx.core.upsert(provider, rev(1), r).unwrap();
    }
    let window = SearchQuery {
        modified: Some(SearchTimeRange::new(Some(150), Some(250))),
        sort: SearchSort::ObjectIdAscending,
        ..SearchQuery::default()
    };
    assert_eq!(ids(&search(&fx.core, window.clone())), vec![2, 3]);
    let notes_window = fx
        .core
        .search(caller(), &ScopedQuery::only(window.clone(), [NOTES]))
        .unwrap();
    assert_eq!(ids(&notes_window), vec![3]);
    assert!(notes_window.objects[0]
        .hit
        .rationale
        .contains(&SearchMatch::ModifiedTime));
    let notes_kind = SearchQuery {
        kind: Some(ObjectKind::Note),
        sort: SearchSort::ModifiedNewest,
        ..SearchQuery::default()
    };
    assert_eq!(ids(&search(&fx.core, notes_kind)), vec![4, 3]);
    assert_eq!(
        fx.core.search(
            caller(),
            &ScopedQuery::all(SearchQuery {
                modified: Some(SearchTimeRange::new(Some(10), Some(1))),
                ..SearchQuery::default()
            })
        ),
        Err(SearchCoreError::Search(SearchError::InvalidModel(
            ModelError::InvalidTimeRange
        )))
    );
}
