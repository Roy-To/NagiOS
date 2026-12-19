//! Profile changes are simulated in the trusted filter, never in query metadata.
use nagi_search_core::{
    nagi_model::{AppId, AppSessionId, ObjectId},
    nagi_search::{
        AccessContext, MetadataRecord, ObjectKind, SearchQuery, VisibilityFilter, Workspace,
    },
    DocumentRevision, MemorySnapshotBackend, ProviderAuthority, ProviderScope, ScopedQuery,
    SearchCore,
};
use std::{cell::Cell, rc::Rc};

const PROVIDER: AppId = AppId(1);
const CALLER: AccessContext = AccessContext::for_application(AppId(2), AppSessionId(3));

struct Publisher;
impl ProviderAuthority for Publisher {
    fn may_publish(&self, provider: AppId) -> bool {
        provider == PROVIDER
    }
}

#[derive(Clone, Copy)]
enum Profile {
    Original,
    Replacement,
}

#[derive(Clone)]
struct Binding(Rc<Cell<Option<Profile>>>);

impl VisibilityFilter for Binding {
    fn can_read_object(&self, access: AccessContext, record: &MetadataRecord) -> bool {
        access == CALLER
            && match self.0.get() {
                Some(Profile::Original) => record.object_id == ObjectId(1),
                Some(Profile::Replacement) => record.object_id == ObjectId(2),
                None => false,
            }
    }

    fn can_read_workspace(&self, _: AccessContext, _: &Workspace) -> bool {
        false
    }
}

#[test]
fn a_profile_move_filters_the_same_query_and_lookup_without_reindexing() {
    let binding = Binding(Rc::new(Cell::new(Some(Profile::Original))));
    let metadata = MemorySnapshotBackend::new();
    let ledger = MemorySnapshotBackend::new();
    let open =
        || SearchCore::open(metadata.clone(), ledger.clone(), binding.clone(), Publisher).unwrap();
    let mut core = open();
    core.register_provider(PROVIDER).unwrap();
    for id in [ObjectId(1), ObjectId(2)] {
        let record = MetadataRecord::new(id, ObjectKind::File, "Sample");
        core.upsert(PROVIDER, DocumentRevision::new(1).unwrap(), record)
            .unwrap();
    }
    let query = ScopedQuery::all(SearchQuery {
        text: Some("sample".into()),
        ..Default::default()
    });
    for (profile, expected) in [
        (Some(Profile::Original), Some(ObjectId(1))),
        (None, None),
        (Some(Profile::Replacement), Some(ObjectId(2))),
        (Some(Profile::Original), Some(ObjectId(1))),
    ] {
        binding.0.set(profile);
        for index in [&core, &open()] {
            let result = index.search(CALLER, &query).unwrap();
            let ids = result
                .objects
                .iter()
                .map(|hit| hit.hit.record.object_id)
                .collect::<Vec<_>>();
            assert_eq!(ids.as_slice(), expected.as_slice());
            for id in [ObjectId(1), ObjectId(2)] {
                let hit = index.get(CALLER, &ProviderScope::All, id).unwrap();
                assert_eq!(
                    hit.map(|h| h.hit.record.object_id),
                    expected.filter(|visible| *visible == id)
                );
            }
        }
    }
}
