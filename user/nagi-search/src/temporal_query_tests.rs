//! M19.04: queries narrowed by time.
//!
//! These tests exercise the `created`, `modified` and `observed` windows of
//! `SearchQuery` together with the other filters, visibility, incremental
//! updates, Workspace results and a reopened store.

use alloc::{string::String, vec, vec::Vec};
use std::sync::{Arc, Mutex};

use nagi_model::{AppId, AppSessionId, ObjectId, WorkspaceId};

use crate::{
    AccessContext, BackendError, MetadataRecord, ObjectKind, SearchMatch, SearchQuery,
    SearchResponse, SearchService, SearchSort, SearchTimeRange, SnapshotBackend, VisibilityFilter,
    VisibilityScope, Workspace,
};

#[derive(Clone, Default)]
struct SharedBackend(Arc<Mutex<Option<Vec<u8>>>>);

impl SnapshotBackend for SharedBackend {
    fn load_snapshot(&mut self) -> Result<Option<Vec<u8>>, BackendError> {
        Ok(self.0.lock().expect("snapshot").clone())
    }

    fn write_snapshot(&mut self, snapshot: &[u8]) -> Result<(), BackendError> {
        *self.0.lock().expect("snapshot") = Some(snapshot.to_vec());
        Ok(())
    }
}

/// Public items are readable; anything else only by its own application.
#[derive(Clone, Copy, Default)]
struct ScopeVisibility;

impl VisibilityFilter for ScopeVisibility {
    fn can_read_object(&self, access: AccessContext, record: &MetadataRecord) -> bool {
        match record.visibility {
            VisibilityScope::Public => true,
            VisibilityScope::SourceApplication => record.source_app == access.app_id,
            VisibilityScope::Private => false,
        }
    }

    fn can_read_workspace(&self, access: AccessContext, workspace: &Workspace) -> bool {
        match workspace.visibility {
            VisibilityScope::Public => true,
            VisibilityScope::SourceApplication => workspace.owner_app == access.app_id,
            VisibilityScope::Private => false,
        }
    }
}

fn open(backend: SharedBackend) -> SearchService<SharedBackend, ScopeVisibility> {
    SearchService::open(backend, ScopeVisibility).expect("open search store")
}

fn viewer() -> AccessContext {
    AccessContext::for_application(AppId(7), AppSessionId(70))
}

fn other_app() -> AccessContext {
    AccessContext::for_application(AppId(8), AppSessionId(80))
}

fn record(
    id: u64,
    kind: ObjectKind,
    title: &str,
    times: (Option<i64>, Option<i64>, Option<i64>),
) -> MetadataRecord {
    let mut record = MetadataRecord::new(ObjectId(id), kind, title);
    record.visibility = VisibilityScope::Public;
    (record.created_at, record.modified_at, record.observed_at) = times;
    record
}

fn workspace(id: u64, title: &str, created: Option<i64>, modified: Option<i64>) -> Workspace {
    let mut workspace = Workspace::new(WorkspaceId(id), title);
    workspace.visibility = VisibilityScope::Public;
    workspace.created_at = created;
    workspace.modified_at = modified;
    workspace
}

fn window(from: Option<i64>, through: Option<i64>) -> Option<SearchTimeRange> {
    Some(SearchTimeRange::new(from, through))
}

fn object_ids(response: &SearchResponse) -> Vec<u64> {
    response
        .objects
        .iter()
        .map(|hit| hit.record.object_id.0)
        .collect()
}

fn workspace_ids(response: &SearchResponse) -> Vec<u64> {
    response
        .workspaces
        .iter()
        .map(|hit| hit.workspace_id.0)
        .collect()
}

/// One day is 86 400 seconds; day `n` starts at `n * DAY`.
const DAY: i64 = 86_400;

fn seed_week(service: &mut SearchService<SharedBackend, ScopeVisibility>) {
    // created, modified, observed
    for (id, kind, title, times) in [
        (
            1,
            ObjectKind::File,
            "Budget plan.txt",
            (Some(DAY), Some(2 * DAY), Some(2 * DAY + 10)),
        ),
        (
            2,
            ObjectKind::Page,
            "Budget article",
            (Some(DAY), Some(3 * DAY - 1), Some(3 * DAY)),
        ),
        (
            3,
            ObjectKind::File,
            "Budget archive.zip",
            (Some(0), Some(DAY - 1), Some(DAY - 1)),
        ),
        (
            4,
            ObjectKind::File,
            "Travel notes.txt",
            (Some(2 * DAY), Some(2 * DAY), Some(2 * DAY)),
        ),
        (
            5,
            ObjectKind::File,
            "Budget undated.txt",
            (None, None, None),
        ),
    ] {
        service
            .upsert_record(record(id, kind, title, times))
            .expect("index record");
    }
}

#[test]
fn a_day_window_returns_only_items_touched_that_day() {
    let mut service = open(SharedBackend::default());
    seed_week(&mut service);

    // "What changed on day 2?" Both ends are inclusive seconds, so day 2 is
    // [2*DAY, 3*DAY - 1]. Item 2 sits on the last second, item 3 on the last
    // second of the day before.
    let day_two = SearchQuery {
        modified: window(Some(2 * DAY), Some(3 * DAY - 1)),
        sort: SearchSort::ModifiedNewest,
        ..SearchQuery::default()
    };
    let response = service.search(viewer(), &day_two).unwrap();
    assert_eq!(object_ids(&response), [2, 1, 4]);
    assert!(response
        .objects
        .iter()
        .all(|hit| hit.rationale.contains(&SearchMatch::ModifiedTime)));

    let day_one = SearchQuery {
        modified: window(Some(DAY), Some(2 * DAY - 1)),
        ..SearchQuery::default()
    };
    assert!(object_ids(&service.search(viewer(), &day_one).unwrap()).is_empty());

    let day_zero = SearchQuery {
        modified: window(Some(0), Some(DAY - 1)),
        ..SearchQuery::default()
    };
    assert_eq!(
        object_ids(&service.search(viewer(), &day_zero).unwrap()),
        [3]
    );
}

#[test]
fn time_windows_are_conjunctive_with_text_kind_and_each_other() {
    let mut service = open(SharedBackend::default());
    seed_week(&mut service);

    let budget_since_day_two = SearchQuery {
        text: Some("budget".into()),
        modified: window(Some(2 * DAY), None),
        ..SearchQuery::default()
    };
    let mut ids = object_ids(&service.search(viewer(), &budget_since_day_two).unwrap());
    ids.sort_unstable();
    assert_eq!(ids, [1, 2]);

    let files_only = SearchQuery {
        kind: Some(ObjectKind::File),
        ..budget_since_day_two.clone()
    };
    let response = service.search(viewer(), &files_only).unwrap();
    assert_eq!(object_ids(&response), [1]);
    assert!(response.objects[0].rationale.contains(&SearchMatch::Kind));

    // Created on day 1 and observed on day 3: only the page satisfies both.
    let created_then_observed = SearchQuery {
        created: window(Some(DAY), Some(2 * DAY - 1)),
        observed: window(Some(3 * DAY), Some(4 * DAY - 1)),
        ..SearchQuery::default()
    };
    let response = service.search(viewer(), &created_then_observed).unwrap();
    assert_eq!(object_ids(&response), [2]);
    let rationale = &response.objects[0].rationale;
    assert!(rationale.contains(&SearchMatch::CreatedTime));
    assert!(rationale.contains(&SearchMatch::ObservedTime));
    assert!(!rationale.contains(&SearchMatch::ModifiedTime));

    // An open-ended window on both sides still excludes items with no time.
    let any_time = SearchQuery {
        text: Some("budget".into()),
        created: window(None, None),
        ..SearchQuery::default()
    };
    let mut ids = object_ids(&service.search(viewer(), &any_time).unwrap());
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3]);
}

#[test]
fn newest_first_inside_a_window_is_deterministic_and_respects_the_limit() {
    let mut service = open(SharedBackend::default());
    for (id, modified) in [(10, 500), (11, 700), (12, 700), (13, 900), (14, 300)] {
        service
            .upsert_record(record(
                id,
                ObjectKind::File,
                "Report",
                (None, Some(modified), None),
            ))
            .unwrap();
    }
    let query = SearchQuery {
        modified: window(Some(400), Some(800)),
        sort: SearchSort::ModifiedNewest,
        limit: 2,
        ..SearchQuery::default()
    };
    // 13 and 14 are outside; the two 700s tie and are ordered by ObjectId.
    let first = service.search(viewer(), &query).unwrap();
    assert_eq!(object_ids(&first), [11, 12]);
    assert_eq!(service.search(viewer(), &query).unwrap(), first);

    let all = SearchQuery { limit: 10, ..query };
    assert_eq!(
        object_ids(&service.search(viewer(), &all).unwrap()),
        [11, 12, 10]
    );
}

#[test]
fn updates_and_removals_move_items_across_a_window() {
    let mut service = open(SharedBackend::default());
    seed_week(&mut service);
    let day_two = SearchQuery {
        modified: window(Some(2 * DAY), Some(3 * DAY - 1)),
        ..SearchQuery::default()
    };

    // Editing the archive on day 2 brings it into the window.
    let mut archive = record(
        3,
        ObjectKind::File,
        "Budget archive.zip",
        (Some(0), Some(2 * DAY + 5), Some(DAY - 1)),
    );
    service.upsert_record(archive.clone()).unwrap();
    let mut ids = object_ids(&service.search(viewer(), &day_two).unwrap());
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3, 4]);

    // A later edit moves it out again; the old time no longer matches.
    archive.modified_at = Some(4 * DAY);
    service.upsert_record(archive).unwrap();
    let mut ids = object_ids(&service.search(viewer(), &day_two).unwrap());
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 4]);

    // A removed item is gone from the window at once.
    service.remove_record(ObjectId(4), 5 * DAY).unwrap();
    let mut ids = object_ids(&service.search(viewer(), &day_two).unwrap());
    ids.sort_unstable();
    assert_eq!(ids, [1, 2]);
}

#[test]
fn hidden_items_inside_a_window_leave_no_trace() {
    let mut service = open(SharedBackend::default());
    seed_week(&mut service);
    let mut private = record(
        20,
        ObjectKind::File,
        "Budget salary.xlsx",
        (Some(2 * DAY), Some(2 * DAY + 1), Some(2 * DAY + 1)),
    );
    private.visibility = VisibilityScope::SourceApplication;
    private.source_app = Some(AppId(7));
    service.upsert_record(private).unwrap();

    let mut shared = workspace(30, "Finance", Some(DAY), Some(2 * DAY));
    shared.objects = vec![ObjectId(1), ObjectId(20)];
    service.upsert_workspace(shared).unwrap();

    let day_two_budget = SearchQuery {
        text: Some("budget".into()),
        modified: window(Some(2 * DAY), Some(3 * DAY - 1)),
        sort: SearchSort::ObjectIdAscending,
        ..SearchQuery::default()
    };

    // The owning application sees its own item in the window and in the group.
    let owner = service.search(viewer(), &day_two_budget).unwrap();
    assert_eq!(object_ids(&owner), [1, 2, 20]);
    assert_eq!(owner.workspace_groups.len(), 1);
    assert_eq!(
        owner.workspace_groups[0].object_ids,
        [ObjectId(1), ObjectId(20)]
    );

    // Another application gets exactly what it would get if the item did not
    // exist: no hit, and a group that only lists what it can read.
    let outsider = service.search(other_app(), &day_two_budget).unwrap();
    assert_eq!(object_ids(&outsider), [1, 2]);
    assert_eq!(outsider.workspace_groups[0].object_ids, [ObjectId(1)]);

    let narrow = SearchQuery {
        modified: window(Some(2 * DAY + 1), Some(2 * DAY + 1)),
        ..day_two_budget
    };
    assert_eq!(
        service.search(other_app(), &narrow).unwrap(),
        SearchResponse::default()
    );
}

#[test]
fn workspace_time_windows_are_inclusive_and_skip_missing_times() {
    let mut service = open(SharedBackend::default());
    for ws in [
        workspace(40, "Trip plan", Some(100), Some(200)),
        workspace(41, "Trip photos", Some(150), Some(300)),
        workspace(42, "Trip undated", None, None),
    ] {
        service.upsert_workspace(ws).unwrap();
    }

    let modified_at_200 = SearchQuery {
        text: Some("trip".into()),
        modified: window(Some(200), Some(200)),
        ..SearchQuery::default()
    };
    let response = service.search(viewer(), &modified_at_200).unwrap();
    assert_eq!(workspace_ids(&response), [40]);
    assert!(response.workspaces[0]
        .rationale
        .contains(&SearchMatch::ModifiedTime));

    let created_from_150 = SearchQuery {
        text: Some("trip".into()),
        created: window(Some(150), None),
        ..SearchQuery::default()
    };
    assert_eq!(
        workspace_ids(&service.search(viewer(), &created_from_150).unwrap()),
        [41]
    );
}

#[test]
fn an_observed_time_window_does_not_return_workspaces() {
    // A Workspace has no observed time. Like an object without one, it must
    // not match a query that asks for things observed in a window.
    let mut service = open(SharedBackend::default());
    service
        .upsert_workspace(workspace(50, "Reading list", Some(10), Some(20)))
        .unwrap();
    service
        .upsert_record(record(
            51,
            ObjectKind::Page,
            "Reading about Servo",
            (Some(10), Some(20), Some(30)),
        ))
        .unwrap();

    let observed = SearchQuery {
        text: Some("reading".into()),
        observed: window(Some(25), Some(35)),
        ..SearchQuery::default()
    };
    let response = service.search(viewer(), &observed).unwrap();
    assert_eq!(object_ids(&response), [51]);
    assert!(
        response.workspaces.is_empty(),
        "a Workspace without an observed time matched an observed window"
    );

    let outside = SearchQuery {
        observed: window(Some(31), None),
        ..observed
    };
    assert_eq!(
        service.search(viewer(), &outside).unwrap(),
        SearchResponse::default()
    );
}

#[test]
fn all_three_windows_still_filter_after_reopening_the_store() {
    let backend = SharedBackend::default();
    let queries: Vec<(SearchQuery, Vec<u64>)> = vec![
        (
            SearchQuery {
                created: window(Some(DAY), Some(DAY)),
                sort: SearchSort::ObjectIdAscending,
                ..SearchQuery::default()
            },
            vec![1, 2],
        ),
        (
            SearchQuery {
                modified: window(None, Some(DAY - 1)),
                ..SearchQuery::default()
            },
            vec![3],
        ),
        (
            SearchQuery {
                observed: window(Some(2 * DAY), Some(2 * DAY + 10)),
                sort: SearchSort::ObjectIdAscending,
                ..SearchQuery::default()
            },
            vec![1, 4],
        ),
    ];
    let before: Vec<SearchResponse> = {
        let mut service = open(backend.clone());
        seed_week(&mut service);
        queries
            .iter()
            .map(|(query, expected)| {
                let response = service.search(viewer(), query).unwrap();
                assert_eq!(&object_ids(&response), expected);
                response
            })
            .collect()
    };

    let reopened = open(backend);
    for ((query, _), earlier) in queries.iter().zip(before) {
        assert_eq!(reopened.search(viewer(), query).unwrap(), earlier);
    }
    let titles: Vec<String> = reopened
        .search(viewer(), &queries[2].0)
        .unwrap()
        .objects
        .into_iter()
        .map(|hit| hit.record.title)
        .collect();
    assert_eq!(titles, ["Budget plan.txt", "Travel notes.txt"]);
}
