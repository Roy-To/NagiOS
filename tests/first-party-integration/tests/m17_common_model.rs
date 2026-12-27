use nagi_files::{Actor as FilesActor, FileName, Location};
use nagi_first_party_integration::{insert_preview_file, IntegratedHost};
use nagi_home_search::{Locale, TypedAction};
use nagi_notes::{Block, BlockKind};
use std::thread;
use std::time::Duration;

fn wait_for_history_growth(
    host: &IntegratedHost,
    baseline: (usize, usize, usize),
    operation: &str,
) -> (usize, usize, usize) {
    for _ in 0..100 {
        let current = host.history.counts().unwrap();
        if current.0 > baseline.0 && current.1 > baseline.1 && current.2 > baseline.2 {
            return current;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("{operation} did not record Activity, a checkpoint, and a revision within 1 second");
}

#[test]
fn notes_and_files_mutations_share_activity_and_checkpoint_actions() {
    let host = IntegratedHost::new().unwrap();
    let baseline = host.history.counts().unwrap();

    let note_session = host.notes.create_note("shared operation model").unwrap();
    note_session
        .append_block(Block::new(
            host.notes.new_block_id(),
            BlockKind::Paragraph("created through the Notes host app".to_owned()),
        ))
        .unwrap();
    let note = note_session.flush().unwrap();
    let after_note = wait_for_history_growth(&host, baseline, "Notes creation");

    let file_resource = {
        let mut files = host.files.lock().unwrap();
        insert_preview_file(
            files.provider_mut(),
            "shared-operation.txt",
            b"before shared rename",
        )
        .unwrap()
    };
    let file_object = host.files_objects.resolve(file_resource).unwrap();
    assert_ne!(note.id, file_object);
    {
        let mut files = host.files.lock().unwrap();
        let entry = files
            .metadata(&Location::parse("shared-operation.txt").unwrap())
            .unwrap();
        files
            .rename(
                &entry,
                &FileName::parse("shared-operation-renamed.txt").unwrap(),
                FilesActor::User,
            )
            .unwrap();
    }
    wait_for_history_growth(&host, after_note, "Files rename");

    let created = host.search("Created an item", Locale::EnUs).unwrap();
    let moved = host.search("Moved an item", Locale::EnUs).unwrap();
    assert!(created
        .results
        .iter()
        .any(|result| matches!(result.action, Some(TypedAction::OpenActivityEvent { .. }))));
    assert!(moved
        .results
        .iter()
        .any(|result| matches!(result.action, Some(TypedAction::OpenActivityEvent { .. }))));

    let checkpoints = host.search("checkpoint", Locale::EnUs).unwrap();
    let checkpoint_actions = checkpoints
        .results
        .iter()
        .filter(|result| result.provider_id.as_str() == "wayback")
        .filter(|result| matches!(result.action, Some(TypedAction::OpenCheckpoint { .. })))
        .count();
    assert!(
        checkpoint_actions >= 2,
        "both representative operations expose the shared checkpoint action"
    );
}
