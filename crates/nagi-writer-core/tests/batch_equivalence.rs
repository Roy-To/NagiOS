//! Compare a content batch with individually validated edits. These cases
//! exclude review operations and leave room for three separate revisions.
use nagi_history::activity::{ActorId, ActorKind};
use nagi_writer_core::*;

const TARGET: ObjectId = ObjectId(3);

fn provenance() -> Provenance {
    Provenance {
        actor: Actor::new(ActorId(1), ActorKind::User),
        source: "host".into(),
        time: 1,
    }
}

fn apply_one_at_a_time(
    doc: &Document,
    ops: &[Operation],
    limits: Limits,
) -> Result<(Document, Vec<Change>), Error> {
    let mut writer = Engine::open(doc.clone(), limits)?;
    let mut changes = Vec::new();
    for op in ops {
        let set = writer.apply(
            writer.document().revision,
            std::slice::from_ref(op),
            provenance(),
        )?;
        changes.extend_from_slice(&set.changes);
    }
    // A successful batch advances the revision once, regardless of length.
    let mut expected = writer.document().clone();
    expected.revision = RevisionId(doc.revision.0 + 1);
    Ok((expected, changes))
}

#[test]
fn mixed_text_batches_match_individual_edits_or_the_first_failure() {
    let mut doc = Document::new(DocumentId(ObjectId(1)), RevisionId(1), String::new()).unwrap();
    doc.issued_ids.extend([2, TARGET.0]);
    doc.sections.push(Section {
        id: ObjectId(2),
        title: String::new(),
        blocks: Vec::new(),
    });
    let replace = |range, text: &str| Operation::ReplaceText {
        object: TARGET,
        range,
        text: text.into(),
    };
    let choices = [
        replace(0..3, "🌊"),
        replace(0..3, ""),
        replace(3..3, "x"),
        replace(0..0, "字"),
        Operation::SetMetadata(Metadata::default()),
        Operation::ApplyStyle {
            object: TARGET,
            style: "Heading2".into(),
        },
        Operation::DeleteObject { object: TARGET },
    ];
    for kind in [
        BlockKind::Paragraph("甲🌊".into()),
        BlockKind::Quote("甲🌊".into()),
        BlockKind::Heading {
            level: 2,
            text: "甲🌊".into(),
        },
        BlockKind::Code {
            language: "rust".into(),
            text: "甲🌊".into(),
        },
    ] {
        doc.sections[0].blocks = vec![Block::new(TARGET, kind)];
        // Keep the initial document exactly at the payload limit without
        // duplicating the model's rules for counting style and language bytes.
        let max_bytes = (1..=512)
            .find(|&max_bytes| {
                doc.validate(Limits {
                    max_bytes,
                    ..Limits::default()
                })
                .is_ok()
            })
            .unwrap();
        let limits = Limits {
            max_bytes,
            ..Limits::default()
        };
        let mut writer = Engine::open(doc.clone(), limits).unwrap();
        for mut code in 0..choices.len().pow(3) {
            let ops: [Operation; 3] = std::array::from_fn(|_| {
                let op = choices[code % choices.len()].clone();
                code /= choices.len();
                op
            });
            let preview = writer.preview(doc.revision, &ops, &provenance());
            match apply_one_at_a_time(&doc, &ops, limits) {
                Ok((expected, changes)) => {
                    let actual = preview.unwrap();
                    assert_eq!(actual.document, expected, "{ops:?}");
                    assert_eq!(actual.changes.unwrap().changes, changes, "{ops:?}");
                }
                Err(error) => {
                    assert_eq!(preview, Err(error.clone()), "{ops:?}");
                    assert_eq!(
                        writer.apply(doc.revision, &ops, provenance()),
                        Err(error),
                        "{ops:?}"
                    );
                }
            }
            assert_eq!(writer.document(), &doc);
            assert_eq!(writer.history().len(), 1);
        }
    }
}
