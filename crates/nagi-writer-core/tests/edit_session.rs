//! Consecutive edits in bounded, in-memory history windows.
//! Run the long case explicitly with --release --test edit_session -- --ignored --nocapture.
use nagi_history::activity::{ActorId, ActorKind};
use nagi_writer_core::{formats::*, *};
use std::time::{Duration, Instant};

fn source() -> Provenance {
    Provenance {
        actor: Actor::new(ActorId(1), ActorKind::User),
        source: "host-edit-session".into(),
        time: 1,
    }
}

fn edit_session(count: usize, window: usize) -> [Vec<Duration>; 2] {
    let limits = Limits {
        max_objects: count + 2,
        max_revisions: window + 1,
        ..Limits::default()
    };
    let mut id = 1;
    let seed = import(
        Format::PlainText,
        &vec!["春の記録 Writer"; count].join("\n\n"),
        DocumentId(ObjectId(id)),
        || {
            id += 1;
            Ok(ObjectId(id))
        },
        limits,
        source(),
    )
    .unwrap();
    assert!(seed.warnings.is_empty());
    let original = seed.document;
    let mut snapshot = original.clone();
    let mut samples = [Vec::new(), Vec::new()];
    let blocks = &original.sections[0].blocks;
    assert_eq!(blocks.len(), count);

    for (part, chunk) in blocks.chunks(window).enumerate() {
        let mut engine = Engine::open(snapshot, limits).unwrap();
        assert_eq!(engine.history().len(), 1);
        for (offset, block) in chunk.iter().enumerate() {
            let index = part * window + offset;
            let op = if index.is_multiple_of(2) {
                Operation::ReplaceText {
                    object: block.id,
                    range: 0.."春".len(),
                    text: "秋".into(),
                }
            } else {
                Operation::ApplyStyle {
                    object: block.id,
                    style: "Quote".into(),
                }
            };
            let ops = [op];
            let provenance = source();
            let before = engine.document().revision;
            let start = Instant::now();
            let result = engine.apply(before, &ops, provenance);
            let elapsed = start.elapsed();
            let changes = result.unwrap();
            assert_eq!(changes.from, before);
            assert_eq!(changes.to, RevisionId(before.0 + 1));
            assert_eq!(changes.changes.len(), 1);
            assert_eq!(changes.changes[0].object, Some(block.id));
            samples[index % 2].push(elapsed);
        }
        assert_eq!(engine.history().len(), chunk.len() + 1);
        // Retain only the final snapshot across windows. Cloning, reopening
        // and dropping prior revisions are outside the apply timing.
        snapshot = engine.document().clone();
    }

    let reopened = Engine::open(snapshot, limits).unwrap();
    let doc = reopened.document();
    assert_eq!(doc.revision, RevisionId(original.revision.0 + count as u64));
    assert_eq!(doc.issued_ids, original.issued_ids);
    assert_eq!(doc.sections[0].blocks.len(), blocks.len());
    for (index, (before, after)) in blocks.iter().zip(&doc.sections[0].blocks).enumerate() {
        assert_eq!(after.id, before.id);
        if index.is_multiple_of(2) {
            assert_eq!(after.kind, BlockKind::Paragraph("秋の記録 Writer".into()));
            assert_eq!(after.style, before.style);
        } else {
            assert_eq!(after.kind, before.kind);
            assert_eq!(after.style, "Quote");
        }
    }
    samples
}

#[test]
fn text_and_style_edits_survive_partial_history_windows() {
    // Odd-sized windows switch which operation runs first on reopen.
    let [text, style] = edit_session(17, 5);
    assert_eq!((text.len(), style.len()), (9, 8));
}

#[test]
#[ignore = "opt-in timing of 10,000 consecutive commits in release mode"]
fn measure_edit_session_10k() {
    // 31 commits plus the opening snapshot alternate the first edit type
    // across windows while keeping at most 32 revisions in the engine.
    let samples = edit_session(10_000, 31);
    for (operation, mut times) in ["ReplaceText", "ApplyStyle"].into_iter().zip(samples) {
        times.sort_unstable();
        let n = times.len();
        assert_eq!(n, 5_000);
        println!(
            "{operation} n={n} median_us={} p95_us={}",
            ((times[n / 2 - 1] + times[n / 2]) / 2).as_micros(),
            times[(95 * n).div_ceil(100) - 1].as_micros()
        );
    }
}
