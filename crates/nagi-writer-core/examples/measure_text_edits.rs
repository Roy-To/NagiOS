//! Measure synthetic UTF-8 insertion and deletion in a single paragraph.
//! Run with `cargo run --release --example measure_text_edits` in this crate.
//! CSV times cover Engine::apply only. Exclude trial 0 when summarizing.
//! Each insert/delete pair uses a fresh engine and verifies both revisions.

use nagi_history::activity::{ActorId, ActorKind};
use nagi_writer_core::{
    Actor, Block, BlockKind, Document, DocumentId, Engine, Limits, ObjectId, Operation, Provenance,
    RevisionId,
};
use std::time::Instant;

fn provenance() -> Provenance {
    Provenance {
        actor: Actor::new(ActorId(10), ActorKind::User),
        source: "synthetic-host".into(),
        time: 123,
    }
}

fn measure(units: usize, point: usize, copies: usize, trial: usize) {
    let pattern = "日本語ABC🌊";
    let base = pattern.repeat(units);
    let offset = base.len() * point / 2;
    let extra = "追記A日".repeat(copies);
    let mut expected = base.clone();
    expected.insert_str(offset, &extra);
    let mut engine = Engine::open(
        Document::new(DocumentId(ObjectId(1)), RevisionId(1), "文書".into()).unwrap(),
        Limits::default(),
    )
    .unwrap();
    let id = ObjectId(3);
    engine
        .apply(
            engine.document().revision,
            &[
                Operation::InsertSection {
                    id: ObjectId(2),
                    index: 0,
                    title: String::new(),
                },
                Operation::InsertBlock {
                    section: ObjectId(2),
                    index: 0,
                    block: Block::new(id, BlockKind::Paragraph(base.clone())),
                },
            ],
            provenance(),
        )
        .unwrap();
    for (label, range, text, want, rev) in [
        ("insert", offset..offset, extra.clone(), &expected, 3),
        (
            "delete",
            offset..offset + extra.len(),
            String::new(),
            &base,
            4,
        ),
    ] {
        let ops = [Operation::ReplaceText {
            object: id,
            range,
            text,
        }];
        let provenance = provenance();
        let old = engine.document().revision;
        let start = Instant::now();
        let result = engine.apply(old, &ops, provenance);
        let ns = start.elapsed().as_nanos();
        result.unwrap();
        assert_eq!(engine.document().revision, RevisionId(rev));
        assert!(engine.document().block(id).unwrap().kind.text() == Some(want.as_str()));
        println!(
            "{trial},{},{offset},{},{label},{ns}",
            base.len(),
            extra.len()
        );
    }
}

fn main() {
    println!("trial,bytes,offset,delta,op,ns");
    // Rotate the starting condition each round. Round zero is warm-up.
    let mut cases = Vec::new();
    for position in 0..=2 {
        for copies in [1, 1024] {
            for units in [6_000, 60_000] {
                cases.push((units, position, copies));
            }
        }
    }
    for trial in 0..=21 {
        for &(units, position, copies) in &cases {
            measure(units, position, copies, trial);
        }
        cases.rotate_left(1);
    }
}
