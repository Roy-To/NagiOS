//! Fresh resolutions against a synthetic profile binding. No live C1 session.
use nagi_ai::{CallerIdentity, ContextAuthority, ContextError, ContextRequest, ContextResolver};
use nagi_model::{AppId, AppSessionId, NodeId, ObjectId};
use std::cell::Cell;

#[derive(Clone, Copy)]
enum Profile {
    Original,
    Replacement,
}

struct Binding {
    caller: CallerIdentity,
    current: Cell<Option<Profile>>,
}

impl ContextAuthority for Binding {
    fn can_read_object(&self, caller: CallerIdentity, id: ObjectId) -> bool {
        caller == self.caller
            && match self.current.get() {
                Some(Profile::Original) => matches!(id, ObjectId(1) | ObjectId(2)),
                Some(Profile::Replacement) => matches!(id, ObjectId(2) | ObjectId(3)),
                None => false,
            }
    }
}

#[test]
fn re_resolving_the_same_selection_rechecks_the_active_profile() {
    let caller = CallerIdentity {
        app_id: AppId(1),
        app_session_id: AppSessionId(2),
        node_id: NodeId(3),
        workspace_id: None,
    };
    let binding = Binding {
        caller,
        current: Cell::new(Some(Profile::Original)),
    };
    let resolve = |selected_object| {
        ContextResolver.resolve(
            ContextRequest {
                caller,
                selected_object,
                candidate_objects: vec![ObjectId(1), ObjectId(2), ObjectId(3)],
            },
            &binding,
        )
    };

    let old = Some(ObjectId(1));
    assert_eq!(
        resolve(old).unwrap().visible_objects(),
        [ObjectId(1), ObjectId(2)]
    );

    // Keep the app, session and candidates unchanged throughout the move.
    binding.current.set(None);
    assert!(resolve(None).unwrap().visible_objects().is_empty());
    assert_eq!(resolve(old), Err(ContextError::SelectedObjectNotVisible));

    binding.current.set(Some(Profile::Replacement));
    assert_eq!(resolve(old), Err(ContextError::SelectedObjectNotVisible));
    let current = resolve(Some(ObjectId(3))).unwrap();
    assert_eq!(current.selected_object(), Some(ObjectId(3)));
    assert_eq!(current.visible_objects(), [ObjectId(2), ObjectId(3)]);

    binding.current.set(Some(Profile::Original));
    assert_eq!(
        resolve(Some(ObjectId(3))),
        Err(ContextError::SelectedObjectNotVisible)
    );
    assert_eq!(
        resolve(old).unwrap().visible_objects(),
        [ObjectId(1), ObjectId(2)]
    );
}
