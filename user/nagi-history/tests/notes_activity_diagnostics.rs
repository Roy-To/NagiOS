use nagi_history::activity::{ActionKind, ActorId, EventResult, Timestamp};
use nagi_history::activity_notes_snapshot::{
    NotesActivitySnapshot, NotesActivitySnapshotError, NotesEdit,
};
use nagi_history::{AppSessionId, NodeId, ObjectId};

#[test]
fn notes_activity_readback_requires_a_typed_edit_record() {
    let mut activity = NotesActivitySnapshot::default();
    let note = ObjectId(12);
    let id = activity
        .append(NotesEdit {
            actor: ActorId(1),
            app_session: AppSessionId(6),
            node: NodeId(1),
            note,
            time: Timestamp::new(10, 0).expect("valid timestamp"),
        })
        .expect("append typed edit");
    let saved = activity.encode();

    let lifecycle_diagnostic = b"nagi-init: service-lifecycle service=nagi.notes catalog_generation=1 launch_generation=1 event=ready\n";
    let structured_diagnostic =
        br#"{"subsystem":"notes","event_code":"save_complete","message_template":"Saved note 12"}"#;
    for diagnostic in [
        lifecycle_diagnostic.as_slice(),
        structured_diagnostic.as_slice(),
    ] {
        assert!(matches!(
            NotesActivitySnapshot::decode(diagnostic),
            Err(NotesActivitySnapshotError::Invalid)
        ));
        let mut mixed = saved.clone();
        mixed.extend_from_slice(diagnostic);
        assert!(matches!(
            NotesActivitySnapshot::decode(&mixed),
            Err(NotesActivitySnapshotError::Invalid)
        ));
    }

    let restored = NotesActivitySnapshot::decode(&saved).expect("decode reserved edit");
    let event = restored.latest().expect("read the original Activity event");
    assert_eq!(event.id(), id);
    assert_eq!(event.action(), ActionKind::ObjectChanged);
    assert_eq!(event.result(), EventResult::Succeeded);
    assert_eq!(event.targets().collect::<Vec<_>>(), [note]);
}
