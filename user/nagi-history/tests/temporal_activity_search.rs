//! M19.04: Activity queried by time through the search-facing contract.

use nagi_history::activity::{
    ActionKind, ActivityAccessPolicy, ActivityDraft, ActivityError, ActivityEvent, ActivityLedger,
    ActivityQuery, ActivityTimeRange, Actor, ActorId, ActorKind, EventResult,
    TemporalActivitySearch, Timestamp,
};
use nagi_history::{ActivityContext, AppId, AppSessionId, NodeId, ObjectId, WorkspaceId};

const DAY: i64 = 86_400;
const ALICE: Actor = Actor::new(ActorId(1), ActorKind::User);
const BOB: Actor = Actor::new(ActorId(2), ActorKind::User);
const CONTEXT: ActivityContext = ActivityContext {
    app_id: AppId(11),
    app_session_id: AppSessionId(12),
    node_id: NodeId(13),
    surface_id: None,
    workspace_id: Some(WorkspaceId(14)),
};

fn at(seconds: i64, nanos: u32) -> Timestamp {
    Timestamp::new(seconds, nanos).expect("valid timestamp")
}

fn day(start: i64, end: i64) -> ActivityTimeRange {
    ActivityTimeRange::new(at(start * DAY, 0), at(end * DAY, 0)).expect("valid range")
}

/// Each person reads only their own events.
struct OwnEventsOnly;

impl ActivityAccessPolicy for OwnEventsOnly {
    fn can_read(&self, viewer: Actor, event: &ActivityEvent) -> bool {
        viewer.id() == event.actor().id()
    }
}

fn event(
    ledger: &mut ActivityLedger,
    when: Timestamp,
    actor: Actor,
    action: ActionKind,
    target: u64,
) {
    let draft = ActivityDraft::new(when, actor, CONTEXT, action)
        .with_target(ObjectId(target))
        .expect("one target")
        .with_result(EventResult::Succeeded);
    ledger.append(draft).expect("append event");
}

/// Appended out of time order on purpose; results must come back by time.
fn ledger() -> ActivityLedger {
    let mut ledger = ActivityLedger::new();
    event(
        &mut ledger,
        at(2 * DAY, 0),
        ALICE,
        ActionKind::ObjectChanged,
        30,
    );
    event(
        &mut ledger,
        at(DAY, 0),
        ALICE,
        ActionKind::ObjectCreated,
        10,
    );
    event(
        &mut ledger,
        at(2 * DAY - 1, 999_999_999),
        ALICE,
        ActionKind::ObjectChanged,
        20,
    );
    event(
        &mut ledger,
        at(DAY + 60, 0),
        BOB,
        ActionKind::ObjectChanged,
        40,
    );
    event(
        &mut ledger,
        at(DAY - 1, 0),
        ALICE,
        ActionKind::ObjectAccessed,
        50,
    );
    ledger
}

fn targets(
    ledger: &ActivityLedger,
    filter: ActivityQuery,
    viewer: Actor,
) -> Vec<(i64, u32, ObjectId)> {
    ledger
        .search(filter, viewer, &OwnEventsOnly)
        .map(|event| {
            let when = event.occurred_at();
            (
                when.seconds(),
                when.nanos(),
                event.targets().next().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_day_window_includes_its_start_and_excludes_the_next_midnight() {
    let ledger = ledger();
    assert_eq!(
        targets(
            &ledger,
            ActivityQuery::default().time_range(day(1, 2)),
            ALICE
        ),
        [
            (DAY, 0, ObjectId(10)),
            (2 * DAY - 1, 999_999_999, ObjectId(20)),
        ]
    );
    // The event at exactly the next midnight belongs to the next day only.
    assert_eq!(
        targets(
            &ledger,
            ActivityQuery::default().time_range(day(2, 3)),
            ALICE
        ),
        [(2 * DAY, 0, ObjectId(30))]
    );
    assert_eq!(
        targets(
            &ledger,
            ActivityQuery::default().time_range(day(0, 1)),
            ALICE
        ),
        [(DAY - 1, 0, ObjectId(50))]
    );
}

#[test]
fn back_to_back_windows_return_every_event_exactly_once_in_time_order() {
    let ledger = ledger();
    let mut split = Vec::new();
    for start in 0..3 {
        split.extend(targets(
            &ledger,
            ActivityQuery::default().time_range(day(start, start + 1)),
            ALICE,
        ));
    }
    let whole = targets(
        &ledger,
        ActivityQuery::default().time_range(day(0, 3)),
        ALICE,
    );
    assert_eq!(split, whole);
    assert_eq!(
        whole
            .iter()
            .map(|(_, _, target)| target.0)
            .collect::<Vec<_>>(),
        [50, 10, 20, 30]
    );
}

#[test]
fn a_time_window_combines_with_action_and_target_filters() {
    let ledger = ledger();
    let changed_on_day_one = ActivityQuery::default()
        .time_range(day(1, 2))
        .action(ActionKind::ObjectChanged);
    assert_eq!(
        targets(&ledger, changed_on_day_one, ALICE),
        [(2 * DAY - 1, 999_999_999, ObjectId(20))]
    );
    let one_object = ActivityQuery::default()
        .time_range(day(0, 3))
        .target(ObjectId(30));
    assert_eq!(
        targets(&ledger, one_object, ALICE),
        [(2 * DAY, 0, ObjectId(30))]
    );
    assert!(targets(
        &ledger,
        ActivityQuery::default()
            .time_range(day(2, 3))
            .target(ObjectId(10)),
        ALICE
    )
    .is_empty());
}

#[test]
fn another_persons_events_in_the_window_are_not_returned() {
    let ledger = ledger();
    let day_one = ActivityQuery::default().time_range(day(1, 2));
    assert_eq!(
        targets(&ledger, day_one, BOB),
        [(DAY + 60, 0, ObjectId(40))]
    );
    assert!(!targets(&ledger, day_one, ALICE)
        .iter()
        .any(|(_, _, target)| *target == ObjectId(40)));
}

#[test]
fn an_empty_window_matches_nothing_and_a_reversed_window_is_rejected() {
    let ledger = ledger();
    let empty = ActivityTimeRange::new(at(DAY, 0), at(DAY, 0)).unwrap();
    assert!(targets(&ledger, ActivityQuery::default().time_range(empty), ALICE).is_empty());
    assert_eq!(
        ActivityTimeRange::new(at(DAY, 1), at(DAY, 0)),
        Err(ActivityError::InvalidTimeRange)
    );
}
