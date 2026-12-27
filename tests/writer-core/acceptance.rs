use nagi_history::activity::{ActorId, ActorKind};
use nagi_writer_core::{adapters::*, formats::*, *};

mod large_document;
mod markdown_losses;
mod paragraph_styles;

fn actor() -> Actor {
    Actor::new(ActorId(10), ActorKind::User)
}
fn provenance() -> Provenance {
    Provenance {
        actor: actor(),
        source: "host-acceptance".into(),
        time: 123,
    }
}
fn message(text: &str) -> Message {
    Message {
        author: actor(),
        time: 123,
        text: text.into(),
    }
}
fn engine() -> Engine {
    let mut e = Engine::open(
        Document::new(DocumentId(ObjectId(1)), RevisionId(1), "Report 報告".into()).unwrap(),
        Limits::default(),
    )
    .unwrap();
    edit(
        &mut e,
        Operation::InsertSection {
            id: ObjectId(2),
            index: 0,
            title: String::new(),
        },
    );
    e
}
fn edit(e: &mut Engine, op: Operation) {
    e.apply(e.document().revision, &[op], provenance()).unwrap();
}
fn insert(e: &mut Engine, id: u64, kind: BlockKind) {
    let first = &e.document().sections[0];
    let op = Operation::InsertBlock {
        section: first.id,
        index: first.blocks.len(),
        block: Block::new(ObjectId(id), kind),
    };
    edit(e, op);
}
fn paragraph(e: &mut Engine, id: u64, text: &str) {
    insert(e, id, BlockKind::Paragraph(text.into()));
}
fn iter_kinds(doc: &Document) -> impl Iterator<Item = &BlockKind> {
    doc.sections.iter().flat_map(|s| &s.blocks).map(|b| &b.kind)
}
fn kinds(doc: &Document) -> Vec<BlockKind> {
    iter_kinds(doc).cloned().collect()
}
fn import_text(format: Format, text: &str) -> ImportResult {
    import_with_limits(format, text, Limits::default()).unwrap()
}
fn import_with_limits(format: Format, text: &str, limits: Limits) -> Result<ImportResult, Error> {
    // Allocate the document first, then its section and blocks from the same sequence.
    let mut id = 1;
    import(
        format,
        text,
        DocumentId(ObjectId(id)),
        || {
            id += 1;
            Ok(ObjectId(id))
        },
        limits,
        provenance(),
    )
}
#[test]
fn h07_comment_budget_counts_each_message_and_its_utf8_text_after_resolution() {
    let mut doc = engine().document().clone();
    doc.styles.retain(|name, _| name == "Body");
    let section = doc.sections[0].id;
    let comment = ObjectId(3);
    // The section is untitled. Each message adds 32 bytes plus its UTF-8 text.
    let exact = doc.metadata.title.len()
        + doc.metadata.language.len()
        + "Body".len()
        + 2 * 32
        + "質問".len()
        + "回答🌊".len();
    let limits = Limits {
        max_bytes: exact,
        ..Limits::default()
    };
    let mut writer = Engine::open(doc, limits).unwrap();
    edit(
        &mut writer,
        Operation::AddComment {
            id: comment,
            object: section,
            message: message("質問"),
        },
    );

    let before = writer.document().clone();
    let reply = |text| Operation::Reply {
        comment,
        message: message(text),
    };
    assert_eq!(
        writer.apply(before.revision, &[reply("回答🌊!")], provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(writer.document(), &before);
    edit(&mut writer, reply("回答🌊"));
    edit(
        &mut writer,
        Operation::Resolve {
            comment,
            resolved: true,
        },
    );

    let saved = writer.document();
    assert!(saved.comments[0].resolved);
    assert_eq!(
        saved.comments[0].messages,
        [message("質問"), message("回答🌊")]
    );
    assert_eq!(
        Engine::open(saved.clone(), limits).unwrap().document(),
        saved
    );
    let short = Limits {
        max_bytes: exact - 1,
        ..limits
    };
    assert!(matches!(
        Engine::open(saved.clone(), short),
        Err(Error::LimitExceeded)
    ));
}
#[test]
fn h01_create_insert_move_delete_and_read_without_ai() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    paragraph(&mut e, 4, "b");
    edit(
        &mut e,
        Operation::MoveObject {
            object: ObjectId(4),
            section: Some(ObjectId(2)),
            index: 0,
        },
    );
    assert_eq!(e.document().sections[0].blocks[0].id, ObjectId(4));
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(3),
        },
    );
    assert!(e.document().block(ObjectId(3)).is_none());
    assert_eq!(
        e.document().block(ObjectId(4)).unwrap().kind.text(),
        Some("b")
    );
}
#[test]
fn h01_move_indexes_match_removal_then_insertion_for_sections_and_blocks() {
    let mut e = engine();
    for index in 1..4 {
        edit(
            &mut e,
            Operation::InsertSection {
                id: ObjectId(2 + index as u64),
                index,
                title: format!("節{index}"),
            },
        );
    }
    for id in 6..10 {
        paragraph(&mut e, id, &format!("段落{id}"));
    }
    let original = e.document();
    let check = |object, section, index, expected: Option<Vec<Section>>| {
        let op = Operation::MoveObject {
            object,
            section,
            index,
        };
        let result = e.preview(original.revision, std::slice::from_ref(&op), &provenance());
        if let Some(sections) = expected {
            let revision = result.unwrap();
            assert_eq!(revision.document.sections, sections);
            assert_eq!(revision.document.issued_ids, original.issued_ids);
            let changes = revision.changes.unwrap().changes;
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0].kind, ChangeKind::Move);
            assert_eq!(changes[0].operation, op);
        } else {
            assert_eq!(result, Err(Error::InvalidIndex));
        }
    };
    for from in 0..4 {
        for to in 0..4 {
            let mut sections = original.sections.clone();
            let section = sections.remove(from);
            let id = section.id;
            sections.insert(to, section);
            check(id, None, to, Some(sections));

            let mut sections = original.sections.clone();
            let block = sections[0].blocks.remove(from);
            let id = block.id;
            sections[0].blocks.insert(to, block);
            check(id, Some(ObjectId(2)), to, Some(sections));
        }
    }
    for to in [4, usize::MAX] {
        check(ObjectId(2), None, to, None);
        check(ObjectId(6), Some(ObjectId(2)), to, None);
    }
    // A different section can append at its current length.
    let mut sections = original.sections.clone();
    let block = sections[0].blocks.remove(2);
    sections[1].blocks.push(block);
    check(ObjectId(8), Some(ObjectId(3)), 0, Some(sections));
    check(ObjectId(8), Some(ObjectId(3)), 1, None);
}

#[test]
fn h02_all_block_types_are_retained() {
    let mut e = engine();
    let reference = Reference {
        resource: ObjectId(900),
        revision: Some(RevisionId(7)),
        object: Some(ObjectId(901)),
        label: "source".into(),
        locator: Some("https://example.invalid/untrusted".into()),
    };
    let blocks = vec![
        BlockKind::Paragraph("p".into()),
        BlockKind::Heading {
            level: 2,
            text: "h".into(),
        },
        BlockKind::List {
            ordered: false,
            items: vec!["item".into()],
        },
        BlockKind::Table(Table::new(vec![vec!["cell".into()]]).unwrap()),
        BlockKind::Quote("q".into()),
        BlockKind::Code {
            language: "rust".into(),
            text: "code".into(),
        },
        BlockKind::Citation(reference.clone()),
        BlockKind::LinkedReference(reference.clone()),
        BlockKind::Figure {
            alt: "image".into(),
            source: Some(reference),
        },
    ];
    for (n, block) in blocks.iter().enumerate() {
        insert(&mut e, 10 + n as u64, block.clone());
    }
    assert_eq!(kinds(e.document()), blocks);

    // Preview every edit from the same snapshot. Other strings such as
    // language tags, list items, cell contents and labels are not text bodies.
    for block in &e.document().sections[0].blocks {
        let mut expected = block.clone();
        let replacement = "日本語🌊";
        let body = match &mut expected.kind {
            BlockKind::Paragraph(text)
            | BlockKind::Heading { text, .. }
            | BlockKind::Quote(text)
            | BlockKind::Code { text, .. } => Some(text),
            BlockKind::List { .. }
            | BlockKind::Table(_)
            | BlockKind::Citation(_)
            | BlockKind::LinkedReference(_)
            | BlockKind::Figure { .. } => None,
        };
        let text = block.kind.text();
        let op = Operation::ReplaceText {
            object: block.id,
            range: 0..text.map_or(0, str::len),
            text: replacement.into(),
        };
        let result = e.preview(e.document().revision, &[op], &provenance());
        if let Some(body) = body {
            assert_eq!(text, Some(body.as_str()));
            *body = replacement.into();
            assert_eq!(result.unwrap().document.block(block.id), Some(&expected));
        } else {
            assert_eq!(text, None);
            assert_eq!(result, Err(Error::InvalidStructure), "{:?}", block.kind);
        }
    }
    assert_eq!(kinds(e.document()), blocks);
}
#[test]
fn h03_invalid_reference_ids_are_rejected_on_edit_and_reopen() {
    let valid = Reference {
        resource: ObjectId(90),
        object: Some(ObjectId(91)),
        revision: Some(RevisionId(7)),
        label: "source".into(),
        locator: None,
    };
    let blocks = |source: Reference| {
        [
            BlockKind::Citation(source.clone()),
            BlockKind::LinkedReference(source.clone()),
            BlockKind::Figure {
                alt: "diagram".into(),
                source: Some(source),
            },
        ]
    };
    for reserved in [0, u64::MAX] {
        for invalid in [
            Reference {
                resource: ObjectId(reserved),
                ..valid.clone()
            },
            Reference {
                object: Some(ObjectId(reserved)),
                ..valid.clone()
            },
            Reference {
                revision: Some(RevisionId(reserved)),
                ..valid.clone()
            },
        ] {
            for (bad, good) in blocks(invalid).into_iter().zip(blocks(valid.clone())) {
                let mut e = engine();
                let before = e.history().to_vec();
                let op = Operation::InsertBlock {
                    section: ObjectId(2),
                    index: 0,
                    block: Block::new(ObjectId(3), bad.clone()),
                };
                assert_eq!(
                    e.apply(e.document().revision, &[op], provenance()),
                    Err(Error::InvalidId),
                    "{bad:?}"
                );
                assert_eq!(e.history(), before);

                // A rejected insert must not reserve its block ID. Corrupt
                // only the reference in the otherwise valid native snapshot.
                insert(&mut e, 3, good);
                let mut native = e.document().clone();
                Engine::open(native.clone(), Limits::default()).unwrap();
                native.sections[0].blocks[0].kind = bad;
                assert_eq!(
                    Engine::open(native, Limits::default()).err(),
                    Some(Error::InvalidId)
                );
            }
        }
    }
}

#[test]
fn h03_ids_stay_stable_across_changes_and_native_reopen() {
    let mut e = engine();
    paragraph(&mut e, 3, "日本語");
    paragraph(&mut e, 4, "untouched");
    edit(
        &mut e,
        Operation::ReplaceText {
            object: ObjectId(3),
            range: 0..3,
            text: "英".into(),
        },
    );
    edit(
        &mut e,
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "Title".into(),
        },
    );
    edit(
        &mut e,
        Operation::MoveObject {
            object: ObjectId(3),
            section: Some(ObjectId(2)),
            index: 1,
        },
    );
    let snapshot = e.document().clone();
    let reopened = Engine::open(snapshot.clone(), Limits::default()).unwrap();
    assert_eq!(reopened.document(), &snapshot);
    assert_eq!(
        snapshot.block(ObjectId(4)).unwrap().kind.text(),
        Some("untouched")
    );
    assert_eq!(snapshot.id, DocumentId(ObjectId(1)));
}
#[test]
fn h03_native_validation_distinguishes_sparse_duplicates_from_unissued_ids() {
    let mut e = engine();
    let high = u64::MAX - 1;
    paragraph(&mut e, high, "first");
    paragraph(&mut e, 10, "second");
    paragraph(&mut e, 7, "deleted");
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(7),
        },
    );
    let mut doc = e.document().clone();
    let limits = Limits::default();
    assert_eq!(doc.validate(limits), Ok(()));
    assert!(doc.issued_ids.contains(&7));

    for id in [1, 2, high] {
        doc.sections[0].blocks[1].id = ObjectId(id);
        assert_eq!(doc.validate(limits), Err(Error::DuplicateId(ObjectId(id))));
    }
    doc.sections[0].blocks[1].id = ObjectId(42);
    assert_eq!(doc.validate(limits), Err(Error::InvalidId));
}

#[test]
fn h03_accepted_section_deletion_keeps_child_ids_reserved_after_reopen() {
    let mut e = engine();
    paragraph(&mut e, 3, "move");
    paragraph(&mut e, 4, "delete");
    paragraph(&mut e, 5, "unreferenced");
    edit(
        &mut e,
        Operation::InsertSection {
            id: ObjectId(6),
            index: 1,
            title: "destination".into(),
        },
    );
    for (id, object) in [(7, 3), (8, 4)] {
        edit(
            &mut e,
            Operation::AddComment {
                id: ObjectId(id),
                object: ObjectId(object),
                message: message("確認"),
            },
        );
    }
    let change = ObjectId(9);
    edit(
        &mut e,
        Operation::Suggest {
            id: change,
            operations: vec![
                Operation::MoveObject {
                    object: ObjectId(3),
                    section: Some(ObjectId(6)),
                    index: 0,
                },
                Operation::DeleteObject {
                    object: ObjectId(2),
                },
            ],
        },
    );
    let pending = e.document().clone();
    edit(&mut e, Operation::Accept { change });
    let saved = e.document();
    assert_eq!(saved.issued_ids, pending.issued_ids);
    assert_eq!(saved.comments, pending.comments);
    assert_eq!(saved.sections.len(), 1);
    assert_eq!(saved.sections[0].id, ObjectId(6));
    assert_eq!(
        saved.sections[0].blocks,
        vec![pending.sections[0].blocks[0].clone()]
    );
    assert!(saved.block(saved.comments[0].object).is_some());
    assert!(saved.block(saved.comments[1].object).is_none());

    let limits = Limits {
        max_objects: saved.issued_ids.len(),
        ..Limits::default()
    };
    let mut reopened = Engine::open(saved.clone(), limits).unwrap();
    let insert = |id| Operation::InsertBlock {
        section: ObjectId(6),
        index: 1,
        block: Block::new(ObjectId(id), BlockKind::Paragraph("new".into())),
    };
    // Even the deleted child without a comment or an explicit operation
    // of its own stays reserved. A fresh ID needs additional capacity.
    for id in [2, 4, 5] {
        assert_eq!(
            reopened.apply(saved.revision, &[insert(id)], provenance()),
            Err(Error::DuplicateId(ObjectId(id)))
        );
    }
    assert_eq!(
        reopened.apply(saved.revision, &[insert(10)], provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(reopened.document(), saved);
    assert_eq!(reopened.history().len(), 1);
    edit(
        &mut reopened,
        Operation::Reply {
            comment: ObjectId(8),
            message: message("削除後"),
        },
    );
    assert_eq!(reopened.document().comments[1].object, ObjectId(4));
    assert_eq!(reopened.document().comments[1].messages.len(), 2);
    assert_eq!(reopened.document().issued_ids, pending.issued_ids);
}

#[test]
fn h03_duplicates_tombstones_and_parent_cycles_are_rejected_atomically() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    let before = e.document().clone();
    let history = e.history().to_vec();
    let prefix = Operation::InsertSection {
        id: ObjectId(5),
        index: 1,
        title: "second".into(),
    };
    for (op, expected) in [
        (
            Operation::MoveObject {
                object: ObjectId(2),
                section: Some(ObjectId(2)),
                index: 0,
            },
            Error::InvalidParent,
        ),
        (
            Operation::InsertBlock {
                section: ObjectId(3),
                index: 0,
                block: Block::new(ObjectId(4), BlockKind::Paragraph("x".into())),
            },
            Error::InvalidParent,
        ),
        (
            Operation::InsertSection {
                id: ObjectId(3),
                index: 0,
                title: "dup".into(),
            },
            Error::DuplicateId(ObjectId(3)),
        ),
    ] {
        let batch = [prefix.clone(), op];
        for ops in [&batch[1..], &batch[..]] {
            assert_eq!(
                e.preview(before.revision, ops, &provenance()).unwrap_err(),
                expected
            );
            assert_eq!(
                e.apply(before.revision, ops, provenance()).unwrap_err(),
                expected
            );
            assert_eq!(e.document(), &before);
            assert_eq!(e.history(), history);
        }
    }
    // A rejected batch must not reserve the valid prefix's ID.
    edit(&mut e, prefix);
    assert_eq!(e.document().sections[1].id, ObjectId(5));
    assert_eq!(e.history().len(), history.len() + 1);
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(3),
        },
    );
    assert_eq!(
        e.apply(
            e.document().revision,
            &[Operation::InsertBlock {
                section: ObjectId(2),
                index: 0,
                block: Block::new(ObjectId(3), BlockKind::Paragraph("reuse".into()))
            }],
            provenance()
        ),
        Err(Error::DuplicateId(ObjectId(3)))
    );
}
#[test]
fn h04_nearest_settings_win_but_cannot_hide_bad_style_ancestors() {
    let mut doc = engine().document().clone();
    for i in 0..=64 {
        doc.styles.insert(
            format!("段落{i}"),
            Style {
                parent: (i > 0).then(|| format!("段落{}", i - 1)),
                formatting: Formatting {
                    bold: match i {
                        0 => Some(true),
                        64 => Some(false),
                        _ => None,
                    },
                    italic: (i == 1).then_some(true),
                    size_points: (i == 32).then_some(15),
                },
            },
        );
    }
    let expected = Formatting {
        bold: Some(false),
        italic: Some(true),
        size_points: Some(15),
    };
    assert_eq!(doc.effective_style("段落64"), Ok(expected.clone()));
    // Vary cycle length and the number of acyclic links preceding it.
    for i in 0..=64 {
        doc.styles.get_mut("段落0").unwrap().parent = Some(format!("段落{i}"));
        assert_eq!(doc.effective_style("段落64"), Err(Error::StyleCycle), "{i}");
    }
    doc.styles.get_mut("段落0").unwrap().parent = Some("missing".into());
    assert_eq!(doc.effective_style("段落64"), Err(Error::InvalidStyle));
    doc.styles.get_mut("段落0").unwrap().parent = None;
    assert_eq!(doc.effective_style("段落64"), Ok(expected));
}

#[test]
fn h03_native_reopen_preserves_deleted_and_surviving_object_identity() {
    let mut e = engine();
    let deleted = ObjectId(3);
    let surviving = ObjectId(4);
    paragraph(&mut e, 3, "retired");
    paragraph(&mut e, 4, "日本語");
    edit(&mut e, Operation::DeleteObject { object: deleted });

    let snapshot = e.document().clone();
    let mut reopened = Engine::open(snapshot.clone(), Limits::default()).unwrap();
    assert_eq!(
        reopened.apply(
            snapshot.revision,
            &[Operation::InsertBlock {
                section: ObjectId(2),
                index: 0,
                block: Block::new(deleted, BlockKind::Paragraph("replacement".into())),
            }],
            provenance()
        ),
        Err(Error::DuplicateId(deleted))
    );
    assert_eq!(reopened.document(), &snapshot);

    edit(
        &mut reopened,
        Operation::ReplaceText {
            object: surviving,
            range: 0..'日'.len_utf8(),
            text: "英".into(),
        },
    );
    let document = reopened.document();
    assert_eq!(document.id, snapshot.id);
    assert_ne!(document.revision, snapshot.revision);
    assert!(document.block(deleted).is_none());
    assert_eq!(
        document.block(surviving).unwrap().kind.text(),
        Some("英本語")
    );
}

#[test]
fn h04_styles_inherit_and_outline_follows_structural_order() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::Heading {
            level: 1,
            text: "一".into(),
        },
    );
    insert(
        &mut e,
        4,
        BlockKind::Heading {
            level: 3,
            text: "三".into(),
        },
    );
    edit(
        &mut e,
        Operation::DefineStyle {
            name: "Body".into(),
            style: Style {
                parent: None,
                formatting: Formatting {
                    bold: Some(true),
                    italic: None,
                    size_points: Some(12),
                },
            },
        },
    );
    edit(
        &mut e,
        Operation::DefineStyle {
            name: "Custom".into(),
            style: Style {
                parent: Some("Body".into()),
                formatting: Formatting {
                    bold: Some(false),
                    italic: Some(true),
                    size_points: None,
                },
            },
        },
    );
    edit(
        &mut e,
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "Custom".into(),
        },
    );
    assert_eq!(
        e.document().effective_style("Custom").unwrap(),
        Formatting {
            bold: Some(false),
            italic: Some(true),
            size_points: Some(12)
        }
    );
    edit(
        &mut e,
        Operation::MoveObject {
            object: ObjectId(4),
            section: Some(ObjectId(2)),
            index: 0,
        },
    );
    assert_eq!(
        e.document()
            .outline()
            .iter()
            .map(|i| (i.id, i.level))
            .collect::<Vec<_>>(),
        vec![(ObjectId(4), 3), (ObjectId(3), 1)]
    );
    let before = e.document().clone();
    assert_eq!(
        e.apply(
            before.revision,
            &[Operation::DefineStyle {
                name: "Body".into(),
                style: Style {
                    parent: Some("Custom".into()),
                    formatting: Formatting::default()
                }
            }],
            provenance()
        ),
        Err(Error::StyleCycle)
    );
    assert_eq!(e.document(), &before);
}
#[test]
fn h04_validate_checks_late_style_references_and_unused_definitions() {
    let mut doc = import_text(Format::PlainText, &vec!["text"; 64].join("\n\n")).document;
    for block in &mut doc.sections[0].blocks {
        block.style = "Caption".into();
    }
    let limits = Limits::default();
    assert_eq!(doc.validate(limits), Ok(()));

    // Even the last block must name a defined style.
    let last = doc.sections[0].blocks.last_mut().unwrap();
    last.style = "Absent".into();
    assert_eq!(doc.validate(limits), Err(Error::InvalidStyle));
    doc.sections[0].blocks.last_mut().unwrap().style = "Caption".into();

    // Invalid definitions cannot hide behind a document that never uses them.
    doc.styles.get_mut("Title").unwrap().parent = Some("Absent".into());
    assert_eq!(doc.validate(limits), Err(Error::InvalidStyle));
    doc.styles.get_mut("Title").unwrap().parent = Some("Title".into());
    assert_eq!(doc.validate(limits), Err(Error::StyleCycle));
}

#[test]
fn h05_text_batches_check_every_byte_limit_after_metadata_and_utf8_changes() {
    let mut seed = engine();
    paragraph(&mut seed, 3, "波");
    let mut original = seed.document().clone();
    original.metadata = Metadata::default();
    original.styles.retain(|name, _| name == "Body");
    // Body definition + block style + metadata title + final paragraph.
    let limits = Limits {
        max_bytes: 2 * "Body".len() + "x".len() + "🌊雪".len(),
        ..Limits::default()
    };
    let mut e = Engine::open(original.clone(), limits).unwrap();
    let replace = |range, text: &str| Operation::ReplaceText {
        object: ObjectId(3),
        range,
        text: text.into(),
    };
    let mut batch = vec![
        replace(0..3, "🌊"),
        replace(4..4, "雪"),
        Operation::SetMetadata(Metadata {
            title: "x".into(),
            ..Metadata::default()
        }),
    ];
    // The transient overflow must fail even if the last edit would undo it.
    let mut overflow = batch.clone();
    overflow.extend([replace(7..7, "!"), replace(7..8, "")]);
    assert_eq!(
        e.apply(original.revision, &overflow, provenance()),
        Err(Error::LimitExceeded)
    );
    batch.push(replace(4..7, "a"));
    let mut invalid = batch.clone();
    invalid.push(replace(1..4, ""));
    assert_eq!(
        e.apply(original.revision, &invalid, provenance()),
        Err(Error::InvalidTextRange)
    );
    assert_eq!(e.document(), &original);
    assert_eq!(e.history().len(), 1);

    batch.push(replace(4..5, "雨"));
    let preview = e.preview(original.revision, &batch, &provenance()).unwrap();
    let changes = e.apply(original.revision, &batch, provenance()).unwrap();
    assert_eq!(changes.changes.len(), batch.len());
    assert_eq!(e.document(), &preview.document);
    assert_eq!(
        kinds(e.document()),
        vec![BlockKind::Paragraph("🌊雨".into())]
    );
    e.document().validate(limits).unwrap();
    assert_eq!(
        e.document().validate(Limits {
            max_bytes: limits.max_bytes - 1,
            ..limits
        }),
        Err(Error::LimitExceeded)
    );
}

#[test]
fn h05_immutable_history_conflicts_and_failed_batches() {
    let mut e = engine();
    let old = e.document().clone();
    paragraph(&mut e, 3, "a");
    assert_eq!(e.history()[1].document, old);
    assert!(matches!(
        e.apply(
            old.revision,
            &[Operation::DeleteObject {
                object: ObjectId(3)
            }],
            provenance()
        ),
        Err(Error::Conflict { .. })
    ));
    let before = e.document().clone();
    let count = e.history().len();
    assert!(e
        .apply(
            before.revision,
            &[
                Operation::ReplaceText {
                    object: ObjectId(3),
                    range: 0..1,
                    text: "b".into()
                },
                Operation::DeleteObject {
                    object: ObjectId(999)
                }
            ],
            provenance()
        )
        .is_err());
    assert_eq!(e.document(), &before);
    assert_eq!(e.history().len(), count);
}
#[test]
fn h05_failed_utf8_edit_rolls_back_style_and_paragraph_then_retries() {
    let mut e = engine();
    let history = e.history().to_vec();
    let revision = e.document().revision;
    let object = ObjectId(3);
    let batch = |range| {
        [
            Operation::DefineStyle {
                name: "Lead".into(),
                style: Style {
                    parent: Some("Quote".into()),
                    formatting: Formatting::default(),
                },
            },
            Operation::InsertBlock {
                section: ObjectId(2),
                index: 0,
                block: Block::new(object, BlockKind::Paragraph("春の記録".into())),
            },
            Operation::ApplyStyle {
                object,
                style: "Lead".into(),
            },
            Operation::ReplaceText {
                object,
                range,
                text: "秋".into(),
            },
        ]
    };

    // Only the last operation fails, inside the first UTF-8 scalar.
    let invalid = batch(0..1);
    assert_eq!(
        e.preview(revision, &invalid, &provenance()),
        Err(Error::InvalidTextRange)
    );
    assert_eq!(e.history(), history);
    assert_eq!(
        e.apply(revision, &invalid, provenance()),
        Err(Error::InvalidTextRange)
    );
    assert_eq!(e.history(), history);

    // The same revision, style name and issued ID must still be usable.
    let retry = batch(0.."春".len());
    let preview = e.preview(revision, &retry, &provenance()).unwrap();
    assert_eq!(e.history(), history);
    e.apply(revision, &retry, provenance()).unwrap();
    assert_eq!(e.history().len(), history.len() + 1);
    assert_eq!(e.history().last(), Some(&preview));
    let block = e.document().block(object).unwrap();
    assert_eq!(block.style, "Lead");
    assert_eq!(block.kind.text(), Some("秋の記録"));
    assert_eq!(
        e.document().effective_style(&block.style).unwrap().italic,
        Some(true)
    );
}

#[test]
fn h06_changesets_cover_add_delete_move_format_and_provenance() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    edit(
        &mut e,
        Operation::MoveObject {
            object: ObjectId(3),
            section: Some(ObjectId(2)),
            index: 0,
        },
    );
    edit(
        &mut e,
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "Title".into(),
        },
    );
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(3),
        },
    );
    let sets: Vec<_> = e
        .history()
        .iter()
        .filter_map(|r| r.changes.as_ref())
        .collect();
    assert_eq!(
        sets.iter().map(|s| s.changes[0].kind).collect::<Vec<_>>(),
        vec![
            ChangeKind::Add,
            ChangeKind::Add,
            ChangeKind::Move,
            ChangeKind::Format,
            ChangeKind::Delete
        ]
    );
    assert!(sets.iter().all(|s| s.provenance == provenance()
        && s.to.0 == s.from.0 + 1
        && s.document == e.document().id));
}
#[test]
fn h06_stored_proposals_reject_reserved_ids_but_allow_proposal_local_targets() {
    let mut e = engine();
    let section = ObjectId(5);
    let block = ObjectId(6);
    let paragraph = |id| Block::new(id, BlockKind::Paragraph("本文".into()));
    let move_to = |object, section| Operation::MoveObject {
        object,
        section: Some(section),
        index: 0,
    };
    let change = ObjectId(4);
    edit(
        &mut e,
        Operation::Suggest {
            id: change,
            operations: vec![
                Operation::InsertSection {
                    id: section,
                    index: 1,
                    title: "新節".into(),
                },
                Operation::InsertBlock {
                    section,
                    index: 0,
                    block: paragraph(block),
                },
                move_to(block, ObjectId(2)),
            ],
        },
    );
    let saved = e.document();
    // Later operations may refer to IDs introduced only inside this proposal.
    assert!(!saved.issued_ids.contains(&section.0));
    assert!(!saved.issued_ids.contains(&block.0));
    let reopened = Engine::open(saved.clone(), Limits::default()).unwrap();
    assert_eq!(
        reopened.preview_suggestion(change).unwrap().block(block),
        Some(&paragraph(block))
    );

    for invalid in [ObjectId(0), ObjectId(u64::MAX)] {
        for op in [
            Operation::InsertSection {
                id: invalid,
                index: 1,
                title: String::new(),
            },
            Operation::InsertBlock {
                section: invalid,
                index: 0,
                block: paragraph(block),
            },
            Operation::InsertBlock {
                section,
                index: 0,
                block: paragraph(invalid),
            },
            Operation::ReplaceText {
                object: invalid,
                range: 0..0,
                text: "字".into(),
            },
            Operation::ReplaceTable {
                object: invalid,
                table: Table::new(vec![vec!["a".into()]]).unwrap(),
            },
            Operation::DeleteObject { object: invalid },
            Operation::ApplyStyle {
                object: invalid,
                style: "Body".into(),
            },
            move_to(invalid, section),
            move_to(block, invalid),
        ] {
            let mut damaged = saved.clone();
            damaged.tracked_changes[0].operations.push(op);
            assert_eq!(
                Engine::open(damaged, Limits::default()).err(),
                Some(Error::InvalidId)
            );
        }
    }
}

#[test]
fn h07_comments_reply_resolve_and_deleted_anchor_preservation() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    edit(
        &mut e,
        Operation::AddComment {
            id: ObjectId(4),
            object: ObjectId(3),
            message: message("質問"),
        },
    );
    edit(
        &mut e,
        Operation::Reply {
            comment: ObjectId(4),
            message: message("answer"),
        },
    );
    edit(
        &mut e,
        Operation::Resolve {
            comment: ObjectId(4),
            resolved: true,
        },
    );
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(3),
        },
    );
    let c = &e.document().comments[0];
    assert_eq!(c.object, ObjectId(3));
    assert_eq!(c.messages.len(), 2);
    assert!(c.resolved);
    assert!(e
        .apply(
            e.document().revision,
            &[Operation::AddComment {
                id: ObjectId(5),
                object: ObjectId(3),
                message: message("orphan")
            }],
            provenance()
        )
        .is_err());
}
#[test]
fn h07_reopen_preserves_deleted_anchors_but_rejects_comment_and_review_ids() {
    let mut e = engine();
    paragraph(&mut e, 3, "body");
    for (id, object) in [(4, 2), (5, 3)] {
        edit(
            &mut e,
            Operation::AddComment {
                id: ObjectId(id),
                object: ObjectId(object),
                message: message("確認"),
            },
        );
    }
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(6),
            operations: vec![Operation::ApplyStyle {
                object: ObjectId(3),
                style: "Caption".into(),
            }],
        },
    );
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(2),
        },
    );
    let snapshot = e.document();
    let limits = Limits::default();
    let reopened = Engine::open(snapshot.clone(), limits).unwrap();
    assert_eq!(reopened.document().comments, snapshot.comments);
    assert_eq!(snapshot.comments[0].object, ObjectId(2));
    assert_eq!(snapshot.comments[1].object, ObjectId(3));

    // These IDs were issued, but none was a section or block.
    for target in [4, 5, 6] {
        let mut malformed = snapshot.clone();
        malformed.comments[0].object = ObjectId(target);
        assert!(
            matches!(
                Engine::open(malformed, limits),
                Err(Error::InvalidStructure)
            ),
            "accepted invalid anchor {target}"
        );
    }
}

#[test]
fn h06_track_changes_preview_accept_reject_and_stale_review() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    let operations = vec![
        Operation::ReplaceText {
            object: ObjectId(3),
            range: 0..1,
            text: "提案".into(),
        },
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "Quote".into(),
        },
    ];
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(4),
            operations: operations.clone(),
        },
    );
    assert_eq!(
        e.document().block(ObjectId(3)).unwrap().kind.text(),
        Some("a")
    );
    let preview = e.preview_suggestion(ObjectId(4)).unwrap();
    let full = e
        .preview(e.document().revision, &operations, &provenance())
        .unwrap();
    assert_eq!(preview, full.document);
    let proposed = preview.block(ObjectId(3)).unwrap();
    assert_eq!(proposed.kind.text(), Some("提案"));
    assert_eq!(proposed.style, "Quote");
    let edits = full.changes.unwrap().changes;
    assert_eq!(edits.len(), 2);
    assert_eq!(edits[0].operation, operations[0]);
    assert_eq!(edits[1].operation, operations[1]);
    let accepted = &e
        .apply(
            e.document().revision,
            &[Operation::Accept {
                change: ObjectId(4),
            }],
            provenance(),
        )
        .unwrap()
        .changes;
    assert_eq!(accepted.len(), 3);
    assert_eq!(accepted[..2], edits);
    assert_eq!(accepted[2].kind, ChangeKind::Review);
    assert_eq!(e.document().block(ObjectId(3)), Some(proposed));
    assert_eq!(
        e.document().tracked_changes[0].status,
        ReviewStatus::Accepted
    );
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(5),
            operations: vec![Operation::DeleteObject {
                object: ObjectId(3),
            }],
        },
    );
    edit(
        &mut e,
        Operation::Reject {
            change: ObjectId(5),
        },
    );
    assert_eq!(
        e.document().tracked_changes[1].status,
        ReviewStatus::Rejected
    );
    assert_eq!(
        e.document().block(ObjectId(3)).unwrap().kind.text(),
        Some("提案")
    );
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(6),
            operations: vec![Operation::DeleteObject {
                object: ObjectId(3),
            }],
        },
    );
    paragraph(&mut e, 7, "concurrent");
    assert!(matches!(
        e.apply(
            e.document().revision,
            &[Operation::Accept {
                change: ObjectId(6)
            }],
            provenance()
        ),
        Err(Error::Conflict { .. })
    ));
    assert!(matches!(
        e.preview_suggestion(ObjectId(6)),
        Err(Error::Conflict { .. })
    ));
}
#[test]
fn h06_reopen_distinguishes_current_stale_and_future_review_bases() {
    let mut e = engine();
    paragraph(&mut e, 3, "reviewed");
    let change = ObjectId(4);
    edit(
        &mut e,
        Operation::Suggest {
            id: change,
            operations: vec![Operation::ApplyStyle {
                object: ObjectId(3),
                style: "Quote".into(),
            }],
        },
    );
    let current = e.document().clone();
    let limits = Limits::default();
    let mut reopened = Engine::open(current.clone(), limits).unwrap();
    assert_eq!(current.tracked_changes[0].base, current.revision);
    edit(&mut reopened, Operation::Accept { change });
    assert_eq!(
        reopened.document().block(ObjectId(3)).unwrap().style,
        "Quote"
    );

    // An older proposal is still inspectable, but can no longer be accepted.
    paragraph(&mut e, 5, "unrelated");
    let mut stale = Engine::open(e.document().clone(), limits).unwrap();
    let revision = stale.document().revision;
    let conflict = Error::Conflict {
        expected: current.revision,
        actual: revision,
    };
    assert_eq!(stale.preview_suggestion(change), Err(conflict.clone()));
    assert_eq!(
        stale.apply(revision, &[Operation::Accept { change }], provenance()),
        Err(conflict)
    );
    assert_eq!(stale.document(), e.document());

    // A later, unrelated edit must never make a malformed proposal current.
    let mut future = current;
    future.tracked_changes[0].base = RevisionId(future.revision.0 + 1);
    assert!(matches!(
        Engine::open(future, limits),
        Err(Error::InvalidReview)
    ));
}

#[test]
fn h06_preview_has_no_effects_and_review_batch_is_rejected() {
    let e = engine();
    let before = e.document().clone();
    let op = Operation::InsertBlock {
        section: ObjectId(2),
        index: 0,
        block: Block::new(ObjectId(3), BlockKind::Paragraph("p".into())),
    };
    let preview = e
        .preview(before.revision, std::slice::from_ref(&op), &provenance())
        .unwrap();
    assert!(preview.document.block(ObjectId(3)).is_some());
    assert_eq!(e.document(), &before);
    assert_eq!(
        e.preview(
            before.revision,
            &[
                op,
                Operation::Suggest {
                    id: ObjectId(4),
                    operations: vec![Operation::DeleteObject {
                        object: ObjectId(3)
                    }]
                }
            ],
            &provenance()
        ),
        Err(Error::InvalidReview)
    );
}
#[test]
fn h06_reopen_checks_stored_fields_without_replaying_a_rejected_proposal() {
    let mut e = engine();
    let object = ObjectId(3);
    let change = ObjectId(4);
    paragraph(&mut e, 3, "初稿");
    let define = |name: &str, size| Operation::DefineStyle {
        name: name.into(),
        style: Style {
            parent: Some("Body".into()),
            formatting: Formatting {
                size_points: Some(size),
                ..Formatting::default()
            },
        },
    };
    let settings = |columns| {
        Operation::SetSettings(Settings {
            columns,
            landscape: true,
        })
    };
    let replace = |range| Operation::ReplaceText {
        object,
        range,
        text: "改".into(),
    };
    edit(
        &mut e,
        Operation::Suggest {
            id: change,
            operations: vec![
                settings(2),
                define("校正", 12),
                Operation::ApplyStyle {
                    object,
                    style: "校正".into(),
                },
                replace(0..3),
            ],
        },
    );
    let pending = e.document().clone();
    edit(&mut e, Operation::Reject { change });
    edit(&mut e, Operation::DeleteObject { object });
    // The proposed style was never installed and the original text is gone.
    // Neither is needed to check the fields stored in the historical record.
    for valid in [&pending, e.document()] {
        Engine::open(valid.clone(), Limits::default()).unwrap();
        for (index, op, error) in [
            (0, settings(0), Error::LimitExceeded),
            (1, define("", 12), Error::InvalidStyle),
            (1, define("校正", 0), Error::InvalidStyle),
            (
                3,
                replace(std::ops::Range { start: 3, end: 0 }),
                Error::InvalidTextRange,
            ),
        ] {
            let mut broken = valid.clone();
            broken.tracked_changes[0].operations[index] = op;
            assert_eq!(Engine::open(broken, Limits::default()).err(), Some(error));
        }
    }
}

#[test]
fn h08_bilingual_markdown_subset_roundtrips() {
    let imported = import_text(Format::Markdown, include_str!("fixtures/bilingual.md"));
    assert!(imported.warnings.is_empty());
    let output = export(Format::Markdown, &imported.document, Limits::default()).unwrap();
    assert_eq!(
        output.warnings.iter().map(|w| &w.kind).collect::<Vec<_>>(),
        vec![&WarningKind::NativeMetadata]
    );
    let reopened = import_text(Format::Markdown, &output.text);
    assert!(reopened.warnings.is_empty());
    assert_eq!(kinds(&reopened.document), kinds(&imported.document));
}
#[test]
fn h08_markdown_quote_preserves_empty_line_and_literal_block_markers() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::Quote("引用\n\n# literal heading\n- literal item".into()),
    );
    paragraph(&mut e, 4, "following paragraph");

    let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
    assert!(output
        .warnings
        .iter()
        .all(|warning| warning.kind == WarningKind::NativeMetadata));
    let reopened = import_text(Format::Markdown, &output.text);
    assert!(reopened.warnings.is_empty());
    assert_eq!(kinds(&reopened.document), kinds(e.document()));
    assert_eq!(
        export(Format::Markdown, &reopened.document, Limits::default())
            .unwrap()
            .text,
        output.text
    );
}
#[test]
fn h08_markdown_unescapes_only_ascii_punctuation_and_keeps_unicode_verbatim() {
    let literal = "春の記録🌊 e\u{301} ＃＊＼";
    let mut input = literal.to_string();
    let mut expected = literal.to_string();
    for byte in b'!'..=b'~' {
        if byte.is_ascii_punctuation() {
            input.push('\\');
            input.push(char::from(byte));
            expected.push(char::from(byte));
        }
    }
    // Backslashes before letters, digits and full-width punctuation are text.
    let suffix = r"\a\1\字\＊🌊";
    input.push_str(suffix);
    expected.push_str(suffix);
    for (source, text) in [(literal, literal), (&input, &expected)] {
        let doc = import_text(Format::Markdown, source);
        assert!(doc.warnings.is_empty(), "{:?}", doc.warnings);
        assert_eq!(
            kinds(&doc.document),
            vec![BlockKind::Paragraph(text.into())]
        );
    }
}

#[test]
fn h08_plaintext_is_literal_and_normalizes_newlines() {
    let input = "# literal\r\n日本語\r\n\r\n<script> *text*";
    let doc = import_text(Format::PlainText, input);
    assert!(doc.warnings.is_empty());
    let output = export(Format::PlainText, &doc.document, Limits::default()).unwrap();
    assert_eq!(output.text, "# literal\n日本語\n\n<script> *text*");
    assert_eq!(
        kinds(&doc.document),
        kinds(&import_text(Format::PlainText, &output.text).document)
    );
}
#[test]
fn h04_deep_headings_keep_structural_levels_when_restyled_and_moved() {
    let doc = import_text(Format::Markdown, "前文\n\n#### 四\n\n##### 五\n\n###### 六").document;
    let section = &doc.sections[0];
    let [intro, four, five, six] = section.blocks.as_slice() else {
        panic!("expected one paragraph and three headings");
    };
    // The visual fallback for levels 4–6 must not flatten their outline.
    for heading in [four, five, six] {
        assert_eq!(heading.style, "Heading3");
    }
    let original = section.id;
    let target = ObjectId(doc.issued_ids.last().unwrap() + 1);
    let entry = |id, section, level, text: &str| OutlineItem {
        id,
        section,
        level,
        text: text.into(),
    };
    let expected = vec![
        entry(six.id, target, 6, "第六"),
        entry(four.id, original, 4, "四"),
        entry(five.id, original, 5, "五"),
    ];
    let ops = [
        Operation::ApplyStyle {
            object: intro.id,
            style: "Heading1".into(),
        },
        Operation::ApplyStyle {
            object: six.id,
            style: "Body".into(),
        },
        Operation::ReplaceText {
            object: six.id,
            range: 0..0,
            text: "第".into(),
        },
        Operation::InsertSection {
            id: target,
            index: 0,
            title: "冒頭".into(),
        },
        Operation::MoveObject {
            object: six.id,
            section: Some(target),
            index: 0,
        },
    ];
    let mut e = Engine::open(doc, Limits::default()).unwrap();
    e.apply(e.document().revision, &ops, provenance()).unwrap();
    let reopened = Engine::open(e.document().clone(), Limits::default()).unwrap();
    let sections = &reopened.document().sections;
    assert_eq!(sections[0].blocks[0].style, "Body");
    assert_eq!(sections[1].blocks[0].style, "Heading1");
    assert_eq!(reopened.document().outline(), expected);
}

#[test]
fn h09_unsupported_markdown_is_preserved_with_line_warnings() {
    let input =
        "![image](https://invalid)\n\n<table>秘密</table>\n\n|a|b|\n|-|-|\n\n**bold** [link](x)";
    let doc = import_text(Format::Markdown, input);
    assert_eq!(doc.warnings.len(), 5);
    assert!(doc.warnings.iter().all(|w| w.line.is_some()));
    let texts: Vec<_> = kinds(&doc.document)
        .iter()
        .map(|k| k.text().unwrap().to_string())
        .collect();
    assert_eq!(texts.join("\n\n"), input);
    let output = export(Format::Markdown, &doc.document, Limits::default()).unwrap();
    assert_eq!(
        kinds(&doc.document),
        kinds(&import_text(Format::Markdown, &output.text).document)
    );
}
#[test]
fn h09_unsupported_table_keeps_escaped_cell_delimiters_visible() {
    let table = "| column | another |\n| --- | --- |\n| 日本語\\|escaped | \\*literal |";
    let input = format!("{table}\n\nLiteral \\| punctuation");
    let imported = import_text(Format::Markdown, &input);
    assert_eq!(
        kinds(&imported.document),
        vec![
            BlockKind::Paragraph(table.into()),
            BlockKind::Paragraph("Literal | punctuation".into()),
        ]
    );
    assert_eq!(
        imported
            .warnings
            .iter()
            .map(|warning| (warning.kind.clone(), warning.line))
            .collect::<Vec<_>>(),
        vec![
            (WarningKind::UnsupportedSyntax, Some(1)),
            (WarningKind::UnsupportedSyntax, Some(2)),
            (WarningKind::UnsupportedSyntax, Some(3)),
        ]
    );

    let exported = export(Format::Markdown, &imported.document, Limits::default()).unwrap();
    let reopened = import_text(Format::Markdown, &exported.text);
    assert!(reopened.warnings.is_empty());
    assert_eq!(kinds(&reopened.document), kinds(&imported.document));
}

#[test]
fn h09_inline_escapes_are_preserved_only_on_unsupported_structured_lines() {
    let clean = r"波\*";
    let raw = r"波\* [リンク](x)";
    let input = format!(
        "# {clean}\n## {raw}\n\n1. {clean}\n2. {raw}\n\n- {clean}\n+ {raw}\n\n> {clean}\n> {raw}"
    );
    let doc = import_text(Format::Markdown, &input);
    assert_eq!(warned_lines(&doc), vec![2, 5, 8, 11]);
    let items = vec!["波*".to_string(), raw.to_string()];
    assert_eq!(
        kinds(&doc.document),
        vec![
            BlockKind::Heading {
                level: 1,
                text: "波*".into()
            },
            BlockKind::Heading {
                level: 2,
                text: raw.into()
            },
            BlockKind::List {
                ordered: true,
                items: items.clone()
            },
            BlockKind::List {
                ordered: false,
                items
            },
            BlockKind::Quote(format!("波*\n{raw}")),
        ]
    );
}
#[test]
fn h09_unclosed_fence_keeps_all_content_and_warns() {
    let doc = import_text(Format::Markdown, "```rust\n秘密\nlast");
    assert_eq!(doc.warnings[0].kind, WarningKind::UnclosedFence);
    assert_eq!(
        doc.document.sections[0].blocks[0].kind.text(),
        Some("```rust\n秘密\nlast")
    );
}
#[test]
fn h09_markdown_code_language_trimming_warns_before_structural_loss() {
    for (language, text, expected_text, expected_warnings) in [
        (" rust ", "日本語🌊", "日本語🌊", 1),
        ("\u{3000}rust\u{a0}", "日本語🌊", "日本語🌊", 1),
        ("rust", "日本語🌊", "日本語🌊", 0),
        (" rust ", "日本語\r🌊", "日本語\n🌊", 1),
    ] {
        let mut e = engine();
        insert(
            &mut e,
            3,
            BlockKind::Code {
                language: language.into(),
                text: text.into(),
            },
        );
        let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
        assert_eq!(output.text, format!("```{language}\n{text}\n```"));
        let reopened = import_text(Format::Markdown, &output.text);
        assert_eq!(
            kinds(&reopened.document),
            vec![BlockKind::Code {
                language: "rust".into(),
                text: expected_text.into(),
            }]
        );
        assert_eq!(
            output
                .warnings
                .iter()
                .filter(|warning| {
                    warning.kind == WarningKind::StructuralLoss
                        && warning.object == Some(ObjectId(3))
                })
                .count(),
            expected_warnings,
            "export warning for language {language:?}"
        );
    }
}

#[test]
fn h09_export_reports_overlapping_structural_losses_once_per_block() {
    let mut e = engine();
    for (i, kind) in [
        BlockKind::Paragraph(" 本文\n".into()),
        BlockKind::Heading {
            level: 1,
            text: "題\n".into(),
        },
        BlockKind::Quote("引用\n".into()),
        BlockKind::Table(Table::new(vec![vec!["表".into()]]).unwrap()),
        BlockKind::Code {
            language: "a\nb".into(),
            text: "甲\r乙".into(),
        },
        BlockKind::List {
            ordered: true,
            items: vec![" 前".into()],
        },
        BlockKind::List {
            ordered: true,
            items: vec![" 後".into()],
        },
    ]
    .into_iter()
    .enumerate()
    {
        insert(&mut e, i as u64 + 3, kind);
    }
    let mut expected = vec![UnsupportedWarning {
        kind: WarningKind::NativeMetadata,
        line: None,
        object: None,
    }];
    for block in &e.document().sections[0].blocks {
        expected.push(UnsupportedWarning {
            kind: if matches!(block.kind, BlockKind::Table(_)) {
                WarningKind::UnsupportedBlock
            } else {
                WarningKind::StructuralLoss
            },
            line: None,
            object: Some(block.id),
        });
    }
    for format in [Format::PlainText, Format::Markdown] {
        let out = export(format, e.document(), Limits::default()).unwrap();
        assert_eq!(out.warnings, expected, "{format:?}");
    }
}
#[test]
fn h09_export_table_and_reference_reports_loss_before_write() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::Table(Table::new(vec![vec!["秘密".into(), "other".into()]]).unwrap()),
    );
    insert(
        &mut e,
        4,
        BlockKind::Citation(Reference {
            resource: ObjectId(99),
            revision: Some(RevisionId(7)),
            object: Some(ObjectId(8)),
            label: "source".into(),
            locator: Some("https://invalid".into()),
        }),
    );
    let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
    assert_eq!(
        output
            .warnings
            .iter()
            .filter(|w| w.kind == WarningKind::UnsupportedBlock)
            .count(),
        2
    );
    assert!(
        output.text.contains("秘密")
            && output.text.contains("source")
            && output.text.contains("99")
    );
}
#[test]
fn h09_text_exports_report_each_lost_section_boundary_once() {
    let mut e = engine();
    paragraph(&mut e, 3, "前半");
    for (index, id, title) in [(1, 4, ""), (2, 5, ""), (3, 6, "付録")] {
        edit(
            &mut e,
            Operation::InsertSection {
                id: ObjectId(id),
                index,
                title: title.into(),
            },
        );
    }
    edit(
        &mut e,
        Operation::InsertBlock {
            section: ObjectId(5),
            index: 0,
            block: Block::new(ObjectId(7), BlockKind::Paragraph("後半".into())),
        },
    );
    for format in [Format::PlainText, Format::Markdown] {
        let output = export(format, e.document(), Limits::default()).unwrap();
        assert_eq!(output.text, "前半\n\n後半\n\n付録");
        let warnings: Vec<_> = output
            .warnings
            .iter()
            .map(|w| (&w.kind, w.object))
            .collect();
        assert_eq!(
            warnings,
            [
                (&WarningKind::NativeMetadata, None),
                (&WarningKind::StructuralLoss, Some(ObjectId(4))),
                (&WarningKind::StructuralLoss, Some(ObjectId(5))),
                (&WarningKind::StructuralLoss, Some(ObjectId(6))),
            ]
        );
        let imported = import_text(format, &output.text);
        assert_eq!(imported.document.sections.len(), 1);
        assert_eq!(imported.document.sections[0].blocks.len(), 3);
    }
}

#[test]
fn h10_unicode_byte_boundaries_and_overflow_ranges_do_not_panic() {
    let mut e = engine();
    paragraph(&mut e, 3, "日本🌊e\u{301}");
    let before = e.document().clone();
    for range in [1..3, 0..usize::MAX, std::ops::Range { start: 8, end: 7 }] {
        assert_eq!(
            e.apply(
                before.revision,
                &[Operation::ReplaceText {
                    object: ObjectId(3),
                    range,
                    text: "x".into()
                }],
                provenance()
            ),
            Err(Error::InvalidTextRange)
        );
        assert_eq!(e.document(), &before);
    }
    edit(
        &mut e,
        Operation::ReplaceText {
            object: ObjectId(3),
            range: 6..10,
            text: "波".into(),
        },
    );
    assert_eq!(
        e.document().block(ObjectId(3)).unwrap().kind.text(),
        Some("日本波e\u{301}")
    );
}

#[test]
fn h10_batch_counts_both_table_replacements_even_when_only_the_last_survives() {
    let mut fixture = engine();
    let table = |text: &str| {
        let mut rows = vec![vec![String::new(); 4]; 4];
        rows[3][3] = text.into();
        Table::new(rows).unwrap()
    };
    insert(&mut fixture, 3, BlockKind::Table(table("original")));
    let before = fixture.document();
    // Each cell costs 24 bytes plus its UTF-8 text. Both individual
    // documents fit, so only the cumulative operation budget can reject this.
    let limits = Limits {
        max_bytes: 2 * 16 * 24 + "表".len(),
        ..Limits::default()
    };
    let mut e = Engine::open(before.clone(), limits).unwrap();
    let replace = |text| Operation::ReplaceTable {
        object: ObjectId(3),
        table: table(text),
    };
    let over = [replace("x"), replace("表")];
    assert_eq!(
        e.preview(before.revision, &over, &provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(
        e.apply(before.revision, &over, provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.document(), before);
    assert_eq!(e.history().len(), 1);

    let exact = [replace(""), replace("表")];
    let preview = e.preview(before.revision, &exact, &provenance()).unwrap();
    let changes = e.apply(before.revision, &exact, provenance()).unwrap();
    assert_eq!(changes.changes.len(), 2);
    assert_eq!(e.document(), &preview.document);
    assert_eq!(
        e.document().block(ObjectId(3)).unwrap().kind,
        BlockKind::Table(table("表"))
    );
    assert_eq!(e.history().len(), 2);
}

#[test]
fn h10_style_assignment_counts_utf8_bytes_at_the_document_limit() {
    let mut doc = import_text(Format::PlainText, "本文").document;
    doc.styles.retain(|name, _| name == "Body");
    doc.styles.insert(
        "強調".into(),
        Style {
            parent: Some("Body".into()),
            formatting: Formatting {
                bold: Some(true),
                ..Default::default()
            },
        },
    );
    // Two style names, the parent name, and one paragraph's style and text.
    let exact = doc.metadata.language.len()
        + "Body".len()
        + "強調".len()
        + "Body".len()
        + "強調".len()
        + "本文".len();
    let object = doc.sections[0].blocks[0].id;
    let apply_style = Operation::ApplyStyle {
        object,
        style: "強調".into(),
    };
    let open = |max_bytes| {
        Engine::open(
            doc.clone(),
            Limits {
                max_bytes,
                ..Limits::default()
            },
        )
        .unwrap()
    };
    let mut short = open(exact - 1);
    assert_eq!(
        short.apply(
            doc.revision,
            std::slice::from_ref(&apply_style),
            provenance()
        ),
        Err(Error::LimitExceeded)
    );
    assert_eq!(short.document(), &doc);
    assert_eq!(short.history().len(), 1);

    let mut fits = open(exact);
    edit(&mut fits, apply_style);
    assert_eq!(fits.document().block(object).unwrap().style, "強調");
}

#[test]
fn h10_limits_and_corrupt_native_inputs_are_rejected() {
    let e = engine();
    let mut doc = e.document().clone();
    doc.sections[0].id = doc.id.0;
    assert!(Engine::open(doc, Limits::default()).is_err());
    let limits = Limits {
        max_bytes: 10,
        ..Limits::default()
    };
    assert_eq!(
        import(
            Format::Markdown,
            &"a".repeat(11),
            DocumentId(ObjectId(1)),
            || Ok(ObjectId(2)),
            limits,
            provenance()
        ),
        Err(Error::LimitExceeded)
    );
    let limits = Limits {
        max_revisions: 1,
        ..Limits::default()
    };
    let mut limited = Engine::open(e.document().clone(), limits).unwrap();
    assert_eq!(
        limited.apply(
            limited.document().revision,
            &[Operation::SetMetadata(Metadata::default())],
            provenance()
        ),
        Err(Error::LimitExceeded)
    );
    assert!(Document::new(DocumentId(ObjectId(0)), RevisionId(1), String::new()).is_err());
    assert!(Document::new(DocumentId(ObjectId(1)), RevisionId(u64::MAX), String::new()).is_err());
}
#[test]
fn h10_stored_review_tables_obey_shape_and_cell_limits_on_reopen() {
    let mut e = engine();
    let original = Table::new(vec![vec!["a".into()]]).unwrap();
    insert(&mut e, 3, BlockKind::Table(original));
    let proposed = Table::new(vec![vec!["b".into(), "c".into()]]).unwrap();
    let operations = |table: Table| {
        [
            Operation::ReplaceTable {
                object: ObjectId(3),
                table: table.clone(),
            },
            Operation::InsertBlock {
                section: ObjectId(2),
                index: 1,
                block: Block::new(ObjectId(5), BlockKind::Table(table)),
            },
        ]
    };
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(4),
            operations: operations(proposed).into(),
        },
    );
    let limits = Limits {
        max_table_cells: 2,
        ..Limits::default()
    };
    let snapshot = e.document();
    assert!(Engine::open(snapshot.clone(), limits).is_ok());

    let empty_rows = Table {
        rows: vec![vec![], vec![]],
    };
    let ragged = Table {
        rows: vec![vec!["a".into()], vec![]],
    };
    let oversized = Table::new(vec![vec![String::new(); 3]]).unwrap();
    for (bad, expected) in [
        (empty_rows, Error::InvalidStructure),
        (ragged, Error::InvalidStructure),
        (oversized, Error::LimitExceeded),
    ] {
        for (index, operation) in operations(bad).into_iter().enumerate() {
            let mut corrupt = snapshot.clone();
            corrupt.tracked_changes[0].operations[index] = operation;
            assert_eq!(
                Engine::open(corrupt, limits).err(),
                Some(expected.clone()),
                "operation {index}"
            );
        }
    }

    // An accepted review remains readable after its target and section are gone.
    edit(
        &mut e,
        Operation::Accept {
            change: ObjectId(4),
        },
    );
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(2),
        },
    );
    let reopened = Engine::open(e.document().clone(), limits).unwrap();
    assert_eq!(reopened.document(), e.document());
}

#[test]
fn h02_table_operations_are_transactional_and_stable() {
    let mut e = engine();
    let mut t = Table::new(vec![vec!["a".into(), "b".into()]]).unwrap();
    insert(&mut e, 3, BlockKind::Table(t.clone()));
    t.insert_row(1, vec!["c".into(), "d".into()]).unwrap();
    t.insert_column(1).unwrap();
    t.set_cell(0, 1, "日本語".into()).unwrap();
    t.delete_row(1).unwrap();
    t.delete_column(2).unwrap();
    edit(
        &mut e,
        Operation::ReplaceTable {
            object: ObjectId(3),
            table: t.clone(),
        },
    );
    assert_eq!(
        e.document().block(ObjectId(3)).unwrap().kind,
        BlockKind::Table(t)
    );
    let before = e.document().clone();
    assert_eq!(
        e.apply(
            before.revision,
            &[Operation::ReplaceTable {
                object: ObjectId(3),
                table: Table { rows: vec![vec![]] }
            }],
            provenance()
        ),
        Err(Error::InvalidStructure)
    );
    assert_eq!(e.document(), &before);
}
#[test]
fn h02_table_undo_redo_append_revisions_and_preserve_other_blocks() {
    let mut e = engine();
    paragraph(&mut e, 9, "unchanged");
    let original = Table::new(vec![vec!["最初".into()]]).unwrap();
    insert(&mut e, 3, BlockKind::Table(original.clone()));
    let replace = |table: &Table| Operation::ReplaceTable {
        object: ObjectId(3),
        table: table.clone(),
    };
    let mut expanded = original.clone();
    expanded.insert_column(1).unwrap();
    expanded
        .insert_row(1, vec!["一".into(), "二".into()])
        .unwrap();
    edit(&mut e, replace(&expanded));
    let mut edited = expanded.clone();
    edited.set_cell(1, 0, "改訂".into()).unwrap();
    edited.delete_column(1).unwrap();
    edit(&mut e, replace(&edited));
    let history = e.history().to_vec();
    for (undo, table) in [
        (true, &expanded),
        (true, &original),
        (false, &expanded),
        (false, &edited),
    ] {
        let from = e.document().revision;
        let changes = if undo {
            e.undo_table_edit(from, provenance())
        } else {
            e.redo_table_edit(from, provenance())
        }
        .unwrap();
        assert_eq!(changes.from, from);
        assert_eq!(changes.to, RevisionId(from.0 + 1));
        assert_eq!(changes.provenance, provenance());
        assert_eq!(changes.changes.len(), 1);
        assert_eq!(changes.changes[0].operation, replace(table));
        assert_eq!(
            e.document().block(ObjectId(3)).unwrap().kind,
            BlockKind::Table(table.clone())
        );
        assert_eq!(
            e.document().block(ObjectId(9)),
            history.last().unwrap().document.block(ObjectId(9))
        );
    }
    assert_eq!(e.history().len(), history.len() + 4);
    assert_eq!(&e.history()[..history.len()], history);
}

#[test]
fn h02_table_history_rejects_stale_edits_and_discards_redo_only_on_commit() {
    let mut e = engine();
    let mut table = Table::new(vec![vec!["a".into()]]).unwrap();
    insert(&mut e, 3, BlockKind::Table(table.clone()));
    let replace = |table| Operation::ReplaceTable {
        object: ObjectId(3),
        table,
    };
    let base = e.document().revision;
    assert_eq!(
        e.undo_table_edit(base, provenance()),
        Err(Error::Unavailable)
    );
    table.set_cell(0, 0, "b".into()).unwrap();
    edit(&mut e, replace(table.clone()));
    let edited = e.document().revision;
    assert_eq!(
        e.undo_table_edit(base, provenance()),
        Err(Error::Conflict {
            expected: base,
            actual: edited
        })
    );
    e.undo_table_edit(edited, provenance()).unwrap();
    let undone = e.document().revision;
    let invalid = replace(Table { rows: vec![] });
    assert_eq!(
        e.apply(undone, &[invalid], provenance()),
        Err(Error::InvalidStructure)
    );
    assert_eq!(
        e.redo_table_edit(edited, provenance()),
        Err(Error::Conflict {
            expected: edited,
            actual: undone
        })
    );
    e.redo_table_edit(undone, provenance()).unwrap();
    e.undo_table_edit(e.document().revision, provenance())
        .unwrap();
    table.set_cell(0, 0, "branch".into()).unwrap();
    edit(&mut e, replace(table));
    assert_eq!(
        e.redo_table_edit(e.document().revision, provenance()),
        Err(Error::Unavailable)
    );
    paragraph(&mut e, 4, "separate transaction");
    assert_eq!(
        e.undo_table_edit(e.document().revision, provenance()),
        Err(Error::Unavailable)
    );
}

#[test]
fn h02_table_batch_undo_fits_the_original_byte_budget_and_retries_atomically() {
    let mut e = engine();
    let table = |n| Table::new(vec![vec!["a".repeat(n)]]).unwrap();
    let replace = |id, n| Operation::ReplaceTable {
        object: ObjectId(id),
        table: table(n),
    };
    insert(&mut e, 3, BlockKind::Table(table(400)));
    insert(&mut e, 4, BlockKind::Table(table(1)));
    let original = e.document().clone();
    let limits = Limits {
        max_bytes: 700,
        max_revisions: 4,
        ..Limits::default()
    };
    let mut e = Engine::open(original.clone(), limits).unwrap();
    let edits = [replace(3, 1), replace(4, 400), replace(3, 2)];
    e.apply(original.revision, &edits, provenance()).unwrap();
    let edited = e.document().clone();
    let mut oversized = provenance();
    oversized.source = "a".repeat(limits.max_bytes + 1);
    assert_eq!(
        e.undo_table_edit(edited.revision, oversized),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.document(), &edited);
    assert_eq!(
        e.undo_table_edit(edited.revision, provenance())
            .unwrap()
            .changes
            .len(),
        2
    );
    assert_eq!(e.document().sections, original.sections);
    e.redo_table_edit(e.document().revision, provenance())
        .unwrap();
    assert_eq!(e.document().sections, edited.sections);
    let history = e.history().to_vec();
    assert_eq!(
        e.undo_table_edit(e.document().revision, provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.history(), history);
}

#[test]
fn h06_only_the_current_style_proposal_can_define_and_format_a_paragraph() {
    let mut e = engine();
    let object = ObjectId(3);
    paragraph(&mut e, object.0, "本文");
    let old = ObjectId(4);
    let current = ObjectId(5);
    for (id, name, parent) in [(old, "旧案", "Title"), (current, "新案", "Quote")] {
        edit(
            &mut e,
            Operation::Suggest {
                id,
                operations: vec![
                    Operation::DefineStyle {
                        name: name.into(),
                        style: Style {
                            parent: Some(parent.into()),
                            formatting: Formatting::default(),
                        },
                    },
                    Operation::ApplyStyle {
                        object,
                        style: name.into(),
                    },
                ],
            },
        );
    }

    let pending = e.document();
    let mut reopened = Engine::open(pending.clone(), Limits::default()).unwrap();
    let conflict = Error::Conflict {
        expected: pending.tracked_changes[0].base,
        actual: pending.revision,
    };
    assert_eq!(reopened.preview_suggestion(old), Err(conflict.clone()));
    assert_eq!(
        reopened.apply(
            pending.revision,
            &[Operation::Accept { change: old }],
            provenance()
        ),
        Err(conflict)
    );
    let preview = reopened.preview_suggestion(current).unwrap();
    assert_eq!(reopened.document(), pending);
    assert_eq!(reopened.history().len(), 1);
    assert_eq!(pending.block(object).unwrap().style, "Body");
    assert!(!pending.styles.contains_key("旧案"));
    assert!(!pending.styles.contains_key("新案"));

    edit(&mut reopened, Operation::Accept { change: current });
    edit(&mut reopened, Operation::Reject { change: old });
    let finished = Engine::open(reopened.document().clone(), Limits::default()).unwrap();
    let doc = finished.document();
    assert_eq!(doc.tracked_changes[0].status, ReviewStatus::Rejected);
    assert_eq!(doc.tracked_changes[1].status, ReviewStatus::Accepted);
    assert_eq!(doc.block(object), preview.block(object));
    assert_eq!(doc.block(object).unwrap().style, "新案");
    assert_eq!(doc.styles, preview.styles);
    assert_eq!(doc.effective_style("旧案"), Err(Error::InvalidStyle));
    assert_eq!(
        doc.effective_style("新案").unwrap(),
        Formatting {
            italic: Some(true),
            ..Formatting::default()
        }
    );
}

#[test]
fn h11_absent_adapters_never_claim_persistence_activity_or_restore() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    let mut absent = Unavailable;
    assert_eq!(
        absent.open(e.document().id, actor()),
        Err(Error::Unavailable)
    );
    assert_eq!(
        absent.create(e.document(), actor()),
        Err(Error::Unavailable)
    );
    assert_eq!(
        absent.save(RevisionId(1), e.document(), actor()),
        Err(Error::Unavailable)
    );
    assert_eq!(
        absent.checkpoint(e.document(), actor()),
        Err(Error::Unavailable)
    );
    assert_eq!(
        absent.record(&activity_record(
            e.history().last().unwrap().changes.as_ref().unwrap()
        )),
        Err(Error::Unavailable)
    );
}
struct ReadGrant {
    reader: Actor,
    document: DocumentId,
}
impl PermissionBoundary for ReadGrant {
    fn authorize(&self, caller: Actor, document: DocumentId, access: Access) -> Result<(), Error> {
        if (caller, document, access) == (self.reader, self.document, Access::Read) {
            Ok(())
        } else {
            Err(Error::PermissionDenied)
        }
    }
}
#[test]
fn h11_search_projection_requires_permission_and_excludes_comments() {
    let mut e = engine();
    insert(
        &mut e,
        9,
        BlockKind::Heading {
            level: 2,
            text: "公開見出し".into(),
        },
    );
    paragraph(&mut e, 3, "visible");
    edit(
        &mut e,
        Operation::AddComment {
            id: ObjectId(4),
            object: ObjectId(3),
            message: message("secret comment"),
        },
    );
    let reference = Reference {
        resource: ObjectId(900),
        revision: Some(RevisionId(7)),
        object: Some(ObjectId(901)),
        label: "private source".into(),
        locator: Some("private locator".into()),
    };
    insert(&mut e, 5, BlockKind::Citation(reference.clone()));
    insert(&mut e, 6, BlockKind::LinkedReference(reference));
    // A quote has text but is outside the search projection.
    insert(&mut e, 7, BlockKind::Quote("private quote".into()));

    let doc = e.document();
    let grant = ReadGrant {
        reader: actor(),
        document: doc.id,
    };
    let other = Actor::new(ActorId(11), ActorKind::User);
    assert_eq!(
        index_items(doc, other, &grant),
        Err(Error::PermissionDenied)
    );
    let other_grant = ReadGrant {
        document: DocumentId(ObjectId(42)),
        ..grant
    };
    assert_eq!(
        index_items(doc, actor(), &other_grant),
        Err(Error::PermissionDenied)
    );
    let item = |object, text: &str| IndexItem {
        document: doc.id,
        revision: doc.revision,
        object,
        text: text.into(),
    };
    assert_eq!(
        index_items(doc, actor(), &grant).unwrap(),
        vec![
            item(doc.id.0, &doc.metadata.title),
            item(ObjectId(9), "公開見出し"),
            item(ObjectId(3), "visible"),
        ]
    );
}
#[test]
fn h03_platform_identity_compatibility_fixture() {
    let id: nagi_model::ObjectId = ObjectId(0x1234);
    let document = DocumentId(id);
    let revision: nagi_history::activity::RevisionId = RevisionId(7);
    assert_eq!(document.0, id);
    assert_eq!(revision, RevisionId::new(7).unwrap());
    assert_eq!(CONTRACT_VERSION, 1);
}
#[test]
fn h11_search_uses_committed_content_across_review_decisions() {
    struct SearchAccess(Result<(), Error>);
    impl PermissionBoundary for SearchAccess {
        fn authorize(&self, _: Actor, _: DocumentId, access: Access) -> Result<(), Error> {
            assert_eq!(access, Access::Read);
            self.0.clone()
        }
    }

    let mut writer = engine();
    paragraph(&mut writer, 3, "旧稿");
    paragraph(&mut writer, 4, "削除予定");
    let title = writer.document().metadata.title.clone();
    let change = ObjectId(5);
    edit(
        &mut writer,
        Operation::Suggest {
            id: change,
            operations: vec![
                Operation::SetMetadata(Metadata {
                    title: "新版".into(),
                    language: "ja".into(),
                }),
                Operation::ReplaceText {
                    object: ObjectId(3),
                    range: 0..3,
                    text: "新".into(),
                },
                Operation::DeleteObject {
                    object: ObjectId(4),
                },
                Operation::InsertBlock {
                    section: ObjectId(2),
                    index: 0,
                    block: Block::new(
                        ObjectId(6),
                        BlockKind::Heading {
                            level: 1,
                            text: "要点".into(),
                        },
                    ),
                },
            ],
        },
    );
    let check = |doc: &Document, expected: &[(u64, &str)]| {
        let items = index_items(doc, actor(), &SearchAccess(Ok(()))).unwrap();
        assert_eq!(items.len(), expected.len());
        for (item, &(id, text)) in items.iter().zip(expected) {
            assert_eq!(item.document, doc.id);
            assert_eq!(item.revision, doc.revision);
            assert_eq!(item.object, ObjectId(id));
            assert_eq!(item.text, text);
        }
        // A previous successful read cannot bypass a provider failure.
        assert_eq!(
            index_items(doc, actor(), &SearchAccess(Err(Error::Unavailable))),
            Err(Error::Unavailable)
        );
    };
    let old = [(1, title.as_str()), (3, "旧稿"), (4, "削除予定")];
    let new = [(1, "新版"), (6, "要点"), (3, "新稿")];
    let pending = writer.document().clone();
    check(&pending, &old);
    let preview = writer.preview_suggestion(change).unwrap();
    assert_eq!(preview.metadata.title, "新版");
    check(writer.document(), &old);
    let mut rejected = Engine::open(pending.clone(), Limits::default()).unwrap();
    edit(&mut rejected, Operation::Reject { change });
    check(rejected.document(), &old);
    edit(&mut writer, Operation::Accept { change });
    check(writer.document(), &new);
    // The decisions can share a revision number in separate history windows.
    assert_eq!(writer.document().revision, rejected.document().revision);
    check(rejected.document(), &old);
    check(&pending, &old);
}

#[test]
fn h08_fenced_code_and_literal_punctuation_roundtrip() {
    let mut e = engine();
    paragraph(&mut e, 3, "# literal\n- no list\n[link](x) \\ end");
    insert(
        &mut e,
        4,
        BlockKind::Code {
            language: "rust".into(),
            text: "```\n~ 日本語\n````".into(),
        },
    );
    let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
    let imported = import_text(Format::Markdown, &output.text);
    assert!(imported.warnings.is_empty());
    assert_eq!(kinds(&imported.document), kinds(e.document()));
}

#[test]
fn h10_import_fixture_keeps_document_and_paragraph_ids_distinct() {
    let text = vec!["段落 Paragraph"; 100].join("\n\n");
    for format in [Format::PlainText, Format::Markdown] {
        let imported = import_text(format, &text);
        assert!(imported.warnings.is_empty());
        let doc = imported.document;
        assert_eq!(doc.sections[0].blocks.len(), 100);
        assert_eq!(doc.issued_ids.len(), 102);
        assert!(doc.sections[0].blocks.iter().all(|b| b.id != doc.id.0));
    }
}

#[test]
fn h10_final_valid_revision_commits_once_and_cannot_wrap_on_reopen() {
    let last = u64::MAX - 1;
    let mut original = engine().document().clone();
    original.revision = RevisionId(last - 1);
    let mut e = Engine::open(original.clone(), Limits::default()).unwrap();
    let insert = |id, index| Operation::InsertBlock {
        section: ObjectId(2),
        index,
        block: Block::new(ObjectId(id), BlockKind::Paragraph("最終稿".into())),
    };
    // A bad second ID must not consume the first ID or the final revision.
    for invalid in [0, u64::MAX] {
        assert_eq!(
            e.apply(
                original.revision,
                &[insert(last, 0), insert(invalid, 1)],
                provenance()
            ),
            Err(Error::InvalidId)
        );
        assert_eq!(e.document(), &original);
        assert_eq!(e.history().len(), 1);
    }
    let batch = [
        insert(last, 0),
        Operation::ApplyStyle {
            object: ObjectId(last),
            style: "Title".into(),
        },
    ];
    let preview = e.preview(original.revision, &batch, &provenance()).unwrap();
    let changes = e.apply(original.revision, &batch, provenance()).unwrap();
    assert_eq!(changes.from, original.revision);
    assert_eq!(changes.to, RevisionId(last));
    assert_eq!(e.history().last(), Some(&preview));
    assert_eq!(e.document().block(ObjectId(last)).unwrap().style, "Title");

    let mut reopened = Engine::open(e.document().clone(), Limits::default()).unwrap();
    for writer in [&mut e, &mut reopened] {
        let history = writer.history().to_vec();
        let next = [insert(3, 1)];
        assert_eq!(
            writer.preview(original.revision, &next, &provenance()),
            Err(Error::Conflict {
                expected: original.revision,
                actual: RevisionId(last)
            })
        );
        assert_eq!(
            writer.preview(RevisionId(last), &next, &provenance()),
            Err(Error::InvalidId)
        );
        assert_eq!(
            writer.apply(RevisionId(last), &next, provenance()),
            Err(Error::InvalidId)
        );
        assert_eq!(writer.history(), history);
    }
}

#[test]
fn h08_fenced_code_language_with_backticks_roundtrips() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::Code {
            language: "~lang`tag".into(),
            text: "~~~~\n`日本語`".into(),
        },
    );
    let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
    assert_eq!(output.text, "~~~~~ ~lang`tag\n~~~~\n`日本語`\n~~~~~");
    assert!(output
        .warnings
        .iter()
        .all(|warning| warning.object.is_none()));
    let reopened = import_text(Format::Markdown, &output.text);
    assert!(reopened.warnings.is_empty());
    assert_eq!(kinds(&reopened.document), kinds(e.document()));
}

#[test]
fn h08_invalid_backtick_info_preserves_the_following_blocks() {
    let imported = import_text(
        Format::Markdown,
        "lead\n```bad`tag\n# continued\n\n~~~ good`tag\n日本語\n~~~",
    );

    assert_eq!(
        kinds(&imported.document),
        vec![
            BlockKind::Paragraph("lead\n```bad`tag".into()),
            BlockKind::Heading {
                level: 1,
                text: "continued".into(),
            },
            BlockKind::Code {
                language: "good`tag".into(),
                text: "日本語".into(),
            },
        ]
    );
    assert_eq!(imported.warnings.len(), 1);
    assert_eq!(imported.warnings[0].kind, WarningKind::UnsupportedSyntax);
    assert_eq!(imported.warnings[0].line, Some(2));
}

#[test]
fn h10_allocator_collisions_and_object_operation_limits_are_explicit() {
    assert!(matches!(
        import(
            Format::PlainText,
            "one",
            DocumentId(ObjectId(1)),
            || Ok(ObjectId(2)),
            Limits::default(),
            provenance()
        ),
        Err(Error::DuplicateId(ObjectId(2)))
    ));
    let limits = Limits {
        max_objects: 3,
        ..Limits::default()
    };
    assert_eq!(
        import_with_limits(Format::Markdown, "a\n\nb", limits),
        Err(Error::LimitExceeded)
    );
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    let limits = Limits {
        max_operations: 1,
        ..Limits::default()
    };
    let e = Engine::open(e.document().clone(), limits).unwrap();
    assert_eq!(
        e.preview(
            e.document().revision,
            &[
                Operation::DeleteObject {
                    object: ObjectId(3)
                },
                Operation::DeleteObject {
                    object: ObjectId(2)
                }
            ],
            &provenance()
        ),
        Err(Error::LimitExceeded)
    );
}
#[test]
fn h10_saved_block_insertions_check_intrinsic_fields_without_a_live_section() {
    let mut e = engine();
    let change = ObjectId(3);
    let limits = Limits {
        max_objects: 10,
        ..Limits::default()
    };
    let list = |count| BlockKind::List {
        ordered: false,
        items: vec![String::new(); count],
    };
    let insertion = |kind| Operation::InsertBlock {
        section: ObjectId(2),
        index: 0,
        block: Block::new(ObjectId(4), kind),
    };
    edit(
        &mut e,
        Operation::Suggest {
            id: change,
            operations: vec![insertion(list(limits.max_objects))],
        },
    );
    edit(&mut e, Operation::Reject { change });
    edit(
        &mut e,
        Operation::DeleteObject {
            object: ObjectId(2),
        },
    );
    let saved = e.document();
    assert!(saved.sections.is_empty());
    assert!(!saved.issued_ids.contains(&4));
    Engine::open(saved.clone(), limits).unwrap();

    let bad_reference = Reference {
        resource: ObjectId(900),
        revision: Some(RevisionId(0)),
        object: None,
        label: "参照".into(),
        locator: None,
    };
    for (kind, error) in [
        (
            BlockKind::Heading {
                level: 0,
                text: "題".into(),
            },
            Error::InvalidStructure,
        ),
        (
            BlockKind::Heading {
                level: 7,
                text: "題".into(),
            },
            Error::InvalidStructure,
        ),
        (list(limits.max_objects + 1), Error::LimitExceeded),
        (BlockKind::Citation(bad_reference.clone()), Error::InvalidId),
        (
            BlockKind::LinkedReference(bad_reference.clone()),
            Error::InvalidId,
        ),
        (
            BlockKind::Figure {
                alt: "図".into(),
                source: Some(bad_reference),
            },
            Error::InvalidId,
        ),
    ] {
        let mut corrupted = saved.clone();
        corrupted.tracked_changes[0].operations[0] = insertion(kind);
        assert_eq!(Engine::open(corrupted, limits).err(), Some(error));
    }
    for (section, id) in [(0, 4), (2, u64::MAX)] {
        let mut corrupted = saved.clone();
        corrupted.tracked_changes[0].operations[0] = Operation::InsertBlock {
            section: ObjectId(section),
            index: 0,
            block: Block::new(ObjectId(id), list(1)),
        };
        assert_eq!(
            Engine::open(corrupted, limits).err(),
            Some(Error::InvalidId)
        );
    }
}

#[test]
fn h10_large_bounded_input_and_empty_structural_elements() {
    let input = "日English🌊".repeat(10000);
    let doc = import_text(Format::PlainText, &input);
    assert_eq!(
        doc.document.sections[0].blocks[0].kind.text(),
        Some(input.as_str())
    );
    let mut e = engine();
    let before = e.document().clone();
    let op = Operation::InsertBlock {
        section: ObjectId(2),
        index: 0,
        block: Block::new(
            ObjectId(3),
            BlockKind::List {
                ordered: false,
                items: vec![String::new(); Limits::default().max_objects + 1],
            },
        ),
    };
    assert_eq!(
        e.apply(before.revision, &[op], provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.document(), &before);
    let table = Table {
        rows: vec![vec![String::new(); 129]; 129],
    };
    assert_eq!(
        table.validate(Limits::default().max_table_cells),
        Err(Error::LimitExceeded)
    );
}
#[test]
fn h09_plaintext_export_warns_when_paragraph_boundaries_cannot_roundtrip() {
    for (text, reopened_count) in [
        ("", 0),
        ("甲\n\n乙", 2),
        ("\n\n先頭", 1),
        ("末尾\n\n", 1),
        ("甲\r\n\n乙", 2),
    ] {
        let mut e = engine();
        paragraph(&mut e, 3, text);
        let out = export(Format::PlainText, e.document(), Limits::default()).unwrap();
        assert_eq!(out.text, text);
        let losses: Vec<_> = out
            .warnings
            .iter()
            .filter(|w| w.kind == WarningKind::StructuralLoss)
            .map(|w| w.object)
            .collect();
        assert_eq!(losses, [Some(ObjectId(3))], "{text:?}");
        let reopened = import_text(Format::PlainText, &out.text);
        assert_eq!(kinds(&reopened.document).len(), reopened_count);
    }

    let mut e = engine();
    paragraph(&mut e, 3, "甲\n乙");
    paragraph(&mut e, 4, "a\n \n\t\nb");
    let out = export(Format::PlainText, e.document(), Limits::default()).unwrap();
    assert!(!out
        .warnings
        .iter()
        .any(|w| w.kind == WarningKind::StructuralLoss));
    let reopened = import_text(Format::PlainText, &out.text);
    assert_eq!(kinds(&reopened.document), kinds(e.document()));
}

#[test]
fn h09_plaintext_whitespace_structure_loss_is_reported() {
    let imported = import_text(Format::PlainText, "\nfirst\n\n\nsecond\n");
    assert_eq!(imported.warnings[0].kind, WarningKind::StructuralLoss);
    let plain = export(Format::PlainText, &imported.document, Limits::default()).unwrap();
    assert_eq!(plain.text, "first\n\nsecond");
}
#[test]
fn h10_near_limit_split_is_atomic_and_can_be_reversed_after_reopen() {
    let prefix = "日🌊".repeat(74_880);
    let suffix = "A日本".repeat(74_880);
    let text = format!("{prefix}{suffix}");
    let original_id = ObjectId(3);
    let split_id = ObjectId(4);
    let mut e = engine();
    paragraph(&mut e, original_id.0, &text);
    let original = e.document().clone();
    let history_len = e.history().len();

    let trim = Operation::ReplaceText {
        object: original_id,
        range: prefix.len()..text.len(),
        text: String::new(),
    };
    let insert_suffix = |text| Operation::InsertBlock {
        section: ObjectId(2),
        index: 1,
        block: Block::new(split_id, BlockKind::Paragraph(text)),
    };
    let oversized = format!("{suffix}{}", "x".repeat(512));
    assert_eq!(
        e.apply(
            original.revision,
            &[trim.clone(), insert_suffix(oversized)],
            provenance(),
        ),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.document(), &original);
    assert_eq!(e.history().len(), history_len);

    let change = e
        .apply(
            original.revision,
            &[trim, insert_suffix(suffix.clone())],
            provenance(),
        )
        .unwrap();
    assert_eq!(change.from, original.revision);
    assert_eq!(change.to, RevisionId(original.revision.0 + 1));
    assert_eq!(change.changes.len(), 2);
    assert_eq!(e.history().len(), history_len + 1);
    assert_eq!(e.history()[history_len - 1].document, original);

    let split = e.document().clone();
    let blocks = &split.sections[0].blocks;
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].id, original_id);
    assert_eq!(blocks[0].kind.text(), Some(prefix.as_str()));
    assert_eq!(blocks[1].id, split_id);
    assert_eq!(blocks[1].kind.text(), Some(suffix.as_str()));
    let mut reopened = Engine::open(split.clone(), Limits::default()).unwrap();
    assert_eq!(reopened.document(), &split);
    reopened
        .apply(
            split.revision,
            &[
                Operation::DeleteObject { object: split_id },
                Operation::ReplaceText {
                    object: original_id,
                    range: prefix.len()..prefix.len(),
                    text: suffix,
                },
            ],
            provenance(),
        )
        .unwrap();
    assert_eq!(
        reopened.document().revision,
        RevisionId(split.revision.0 + 1)
    );
    assert_eq!(
        reopened.document().sections[0].blocks,
        original.sections[0].blocks
    );
    assert_eq!(reopened.history()[0].document, split);
}

#[test]
fn h10_export_counts_separators_around_empty_parts_and_escaped_section_titles() {
    let mut e = engine();
    for format in [Format::Markdown, Format::PlainText] {
        let out = export(format, e.document(), Limits::default()).unwrap();
        assert!(out.text.is_empty());
    }
    paragraph(&mut e, 3, "");
    paragraph(&mut e, 4, "");
    let title = "*".repeat(256);
    edit(
        &mut e,
        Operation::InsertSection {
            id: ObjectId(5),
            index: 1,
            title: title.clone(),
        },
    );
    for (index, text) in ["", "末", ""].into_iter().enumerate() {
        edit(
            &mut e,
            Operation::InsertBlock {
                section: ObjectId(5),
                index,
                block: Block::new(
                    ObjectId(6 + index as u64),
                    BlockKind::Paragraph(text.into()),
                ),
            },
        );
    }
    let doc = e.document();
    let plain = export(Format::PlainText, doc, Limits::default()).unwrap();
    assert_eq!(plain.text, ["", "", &title, "", "末", ""].join("\n\n"));
    let expected = ["", "", &r"\*".repeat(256), "", "末", ""].join("\n\n");
    let mut limits = Limits {
        max_bytes: expected.len(),
        ..Limits::default()
    };
    assert_eq!(
        export(Format::Markdown, doc, limits).unwrap().text,
        expected
    );
    // The last part is empty: its separator alone exceeds this budget.
    limits.max_bytes -= 1;
    doc.validate(limits).unwrap();
    assert_eq!(
        export(Format::Markdown, doc, limits),
        Err(Error::LimitExceeded)
    );
}

#[test]
fn h10_every_utf8_boundary_is_checked_against_scalar_positions() {
    let text = "日A🌊e\u{301}";
    let mut fixture = engine();
    paragraph(&mut fixture, 3, text);
    let before = fixture.document();
    for start in 0..=text.len() + 1 {
        for end in 0..=text.len() + 1 {
            // Each edit starts from the same snapshot with its own history.
            let mut e = Engine::open(before.clone(), Limits::default()).unwrap();
            let result = e.apply(
                before.revision,
                &[Operation::ReplaceText {
                    object: ObjectId(3),
                    range: start..end,
                    text: "置換".into(),
                }],
                provenance(),
            );
            if start <= end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                assert!(result.is_ok());
                let expected = format!("{}置換{}", &text[..start], &text[end..]);
                assert_eq!(
                    e.document().block(ObjectId(3)).unwrap().kind.text(),
                    Some(expected.as_str())
                );
            } else {
                assert_eq!(result, Err(Error::InvalidTextRange));
                assert_eq!(e.document(), before);
                assert_eq!(e.history().len(), 1);
            }
        }
    }
}
#[test]
fn h11_accepted_edits_keep_proposer_but_record_the_reviewer_in_activity() {
    let mut e = engine();
    paragraph(&mut e, 3, "draft");
    let object = ObjectId(3);
    let change = ObjectId(4);
    let proposer = Provenance {
        actor: Actor::new(ActorId(23), ActorKind::User),
        source: "suggestion".into(),
        time: 100,
    };
    let edits = vec![
        Operation::ReplaceText {
            object,
            range: 0..5,
            text: "校正済み".into(),
        },
        Operation::ApplyStyle {
            object,
            style: "Caption".into(),
        },
    ];
    let suggestion = Operation::Suggest {
        id: change,
        operations: edits.clone(),
    };
    e.apply(e.document().revision, &[suggestion], proposer.clone())
        .unwrap();

    let from = e.document().revision;
    let reviewer = provenance();
    let accepted = e
        .apply(from, &[Operation::Accept { change }], reviewer.clone())
        .unwrap();
    assert_eq!(accepted.provenance, reviewer);
    assert_eq!(
        activity_record(accepted),
        ActivityRecord {
            document: DocumentId(ObjectId(1)),
            from,
            to: RevisionId(from.0 + 1),
            actor: reviewer.actor,
            time: reviewer.time,
            changes: vec![
                (ChangeKind::Text, Some(object)),
                (ChangeKind::Format, Some(object)),
                (ChangeKind::Review, Some(change)),
            ],
        }
    );
    let tracked = &e.document().tracked_changes[0];
    assert_eq!(tracked.status, ReviewStatus::Accepted);
    assert_eq!(tracked.provenance, proposer);
    assert_eq!(tracked.operations, edits);
}

#[test]
fn h11_activity_projection_contains_only_identity_and_categories() {
    let mut e = engine();
    paragraph(&mut e, 3, "secret document text");
    let projection = activity_record(e.history().last().unwrap().changes.as_ref().unwrap());
    assert_eq!(
        projection.changes,
        vec![(ChangeKind::Add, Some(ObjectId(3)))]
    );
    assert_eq!(projection.actor, actor());
    assert_eq!(projection.document, e.document().id);
    assert!(!format!("{projection:?}").contains("secret document text"));
}

#[test]
fn h11_activity_keeps_comment_targets_but_is_independent_of_private_payloads() {
    let block = ObjectId(3);
    let thread = ObjectId(4);
    let project = |payload: &str| {
        let mut e = engine();
        let mut origin = provenance();
        origin.source = format!("source {payload}");
        let edits = [
            Operation::InsertBlock {
                section: ObjectId(2),
                index: 0,
                block: Block::new(block, BlockKind::Paragraph(format!("text {payload}"))),
            },
            Operation::AddComment {
                id: thread,
                object: block,
                message: message(&format!("comment {payload}")),
            },
            Operation::Reply {
                comment: thread,
                message: message(&format!("reply {payload}")),
            },
            Operation::SetMetadata(Metadata {
                title: format!("title {payload}"),
                ..Metadata::default()
            }),
        ];
        let changes = e.apply(e.document().revision, &edits, origin).unwrap();
        activity_record(changes)
    };
    let record = project("短文");
    assert_eq!(record, project("a different and longer private message"));
    assert_eq!(
        record.changes,
        [
            (ChangeKind::Add, Some(block)),
            (ChangeKind::Comment, Some(block)),
            (ChangeKind::Comment, Some(thread)),
            (ChangeKind::Metadata, None),
        ]
    );
}

#[test]
fn h07_reply_limit_is_per_thread_and_failed_batches_can_be_retried() {
    let mut e = engine();
    let full = ObjectId(3);
    let other = ObjectId(4);
    for id in [full, other] {
        edit(
            &mut e,
            Operation::AddComment {
                id,
                object: ObjectId(2),
                message: message("質問"),
            },
        );
    }
    let limits = Limits {
        max_objects: 12,
        ..Limits::default()
    };
    let mut e = Engine::open(e.document().clone(), limits).unwrap();
    let reply = |comment, text| Operation::Reply {
        comment,
        message: message(text),
    };
    // The opening message counts, even when subsequent replies are empty.
    let fill = vec![reply(full, ""); limits.max_objects - 1];
    e.apply(e.document().revision, &fill, provenance()).unwrap();
    edit(&mut e, reply(other, "別の回答"));
    let before = e.document().clone();
    assert_eq!(before.comments[0].messages.len(), limits.max_objects);
    assert_eq!(before.comments[1].messages.len(), 2);

    let batch = [
        Operation::Resolve {
            comment: other,
            resolved: true,
        },
        reply(full, "追記"),
    ];
    let history = e.history().len();
    assert_eq!(
        e.apply(before.revision, &batch, provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.document(), &before);
    assert_eq!(e.history().len(), history);

    let larger = Limits {
        max_objects: limits.max_objects + 1,
        ..limits
    };
    let mut retry = Engine::open(before.clone(), larger).unwrap();
    retry.apply(before.revision, &batch, provenance()).unwrap();
    let doc = retry.document();
    assert!(doc.comments[1].resolved);
    assert_eq!(doc.comments[0].messages.len(), larger.max_objects);
    assert_eq!(doc.comments[0].messages.last(), Some(&message("追記")));
    assert_eq!(doc.issued_ids, before.issued_ids);
    assert_eq!(
        Engine::open(doc.clone(), limits).err(),
        Some(Error::LimitExceeded)
    );
}

#[test]
fn h03_sections_move_with_children_and_invalid_positions_leave_snapshot_intact() {
    let mut e = engine();
    paragraph(&mut e, 3, "child");
    edit(
        &mut e,
        Operation::InsertSection {
            id: ObjectId(4),
            index: 1,
            title: "second".into(),
        },
    );
    edit(
        &mut e,
        Operation::MoveObject {
            object: ObjectId(2),
            section: None,
            index: 1,
        },
    );
    assert_eq!(e.document().sections[1].blocks[0].id, ObjectId(3));
    paragraph(&mut e, 5, "new first section");
    assert_eq!(e.document().sections[0].id, ObjectId(4));
    assert_eq!(e.document().sections[0].blocks.len(), 1);
    assert_eq!(e.document().sections[0].blocks[0].id, ObjectId(5));
    assert_eq!(e.document().sections[1].blocks.len(), 1);
    edit(
        &mut e,
        Operation::MoveObject {
            object: ObjectId(3),
            section: Some(ObjectId(4)),
            index: 0,
        },
    );
    assert_eq!(e.document().sections[0].blocks.len(), 2);
    assert_eq!(e.document().sections[0].blocks[0].id, ObjectId(3));
    assert_eq!(e.document().sections[0].blocks[1].id, ObjectId(5));
    assert!(e.document().sections[1].blocks.is_empty());
    let before = e.document().clone();
    assert_eq!(
        e.apply(
            before.revision,
            &[Operation::MoveObject {
                object: ObjectId(3),
                section: Some(ObjectId(4)),
                index: usize::MAX
            }],
            provenance()
        ),
        Err(Error::InvalidIndex)
    );
    assert_eq!(e.document(), &before);
}
#[test]
fn h06_stale_review_can_be_rejected_without_replaying_or_changing_its_neighbors() {
    let mut e = engine();
    let change = ObjectId(5);
    let object = ObjectId(3);
    paragraph(&mut e, 3, "draft");
    for id in [ObjectId(4), change, ObjectId(6)] {
        edit(
            &mut e,
            Operation::Suggest {
                id,
                operations: vec![Operation::DeleteObject { object }],
            },
        );
    }
    edit(&mut e, Operation::DeleteObject { object });
    let before = e.document().clone();
    let accept = Operation::Accept { change };
    let reject = Operation::Reject { change };
    let missing = ObjectId(7);
    assert_eq!(
        e.preview(
            before.revision,
            std::slice::from_ref(&accept),
            &provenance()
        ),
        Err(Error::Conflict {
            expected: before.tracked_changes[1].base,
            actual: before.revision,
        })
    );
    assert_eq!(
        e.preview(
            before.revision,
            &[Operation::Reject { change: missing }],
            &provenance()
        ),
        Err(Error::MissingObject(missing))
    );
    let preview = e
        .preview(
            before.revision,
            std::slice::from_ref(&reject),
            &provenance(),
        )
        .unwrap();
    assert_eq!(e.document(), &before);
    let mut expected = before.tracked_changes.clone();
    expected[1].status = ReviewStatus::Rejected;
    assert_eq!(preview.document.tracked_changes, expected);
    assert_eq!(preview.document.revision, RevisionId(before.revision.0 + 1));
    let changes = e
        .apply(before.revision, std::slice::from_ref(&reject), provenance())
        .unwrap();
    assert_eq!(
        changes.changes,
        vec![Change {
            kind: ChangeKind::Review,
            object: Some(change),
            operation: reject,
        }]
    );
    assert_eq!(e.document(), &preview.document);
    assert_eq!(e.document().sections, before.sections);
    assert_eq!(
        e.preview(e.document().revision, &[accept], &provenance()),
        Err(Error::InvalidReview)
    );
    assert_eq!(e.preview_suggestion(change), Err(Error::InvalidReview));
}

#[test]
fn h06_review_nested_operations_and_duplicate_decisions_fail() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    let before = e.document().clone();
    assert_eq!(
        e.apply(
            before.revision,
            &[Operation::Suggest {
                id: ObjectId(4),
                operations: vec![Operation::Accept {
                    change: ObjectId(4)
                }]
            }],
            provenance()
        ),
        Err(Error::InvalidReview)
    );
    assert_eq!(e.document(), &before);
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(4),
            operations: vec![Operation::DeleteObject {
                object: ObjectId(3),
            }],
        },
    );
    edit(
        &mut e,
        Operation::Accept {
            change: ObjectId(4),
        },
    );
    assert!(e.document().block(ObjectId(3)).is_none());
    assert_eq!(
        e.apply(
            e.document().revision,
            &[Operation::Accept {
                change: ObjectId(4)
            }],
            provenance()
        ),
        Err(Error::InvalidReview)
    );
}

#[test]
fn h06_review_capacity_failure_keeps_the_entire_pending_change_recoverable() {
    let mut e = engine();
    paragraph(&mut e, 3, "a");
    let change = ObjectId(4);
    let suffix = "字".repeat(200);
    edit(
        &mut e,
        Operation::Suggest {
            id: change,
            operations: vec![
                Operation::ReplaceText {
                    object: ObjectId(3),
                    range: 0..1,
                    text: "b".into(),
                },
                Operation::ReplaceText {
                    object: ObjectId(3),
                    range: 1..1,
                    text: suffix.clone(),
                },
            ],
        },
    );

    // Reopen with room for the pending payload, but not a second copy of
    // its 600-byte suffix in the paragraph alongside the retained review.
    let pending = e.document().clone();
    let mut small = Engine::open(
        pending.clone(),
        Limits {
            max_bytes: 1024,
            ..Limits::default()
        },
    )
    .unwrap();
    let accept = Operation::Accept { change };
    assert_eq!(small.preview_suggestion(change), Err(Error::LimitExceeded));
    assert_eq!(
        small.apply(
            pending.revision,
            std::slice::from_ref(&accept),
            provenance()
        ),
        Err(Error::LimitExceeded)
    );
    assert_eq!(small.document(), &pending);
    assert_eq!(small.history().len(), 1);

    // Either decision is still possible from the unmodified revision.
    let mut retry = Engine::open(small.document().clone(), Limits::default()).unwrap();
    edit(&mut small, Operation::Reject { change });
    assert_eq!(small.document().sections, pending.sections);
    assert_eq!(
        small.document().tracked_changes[0].status,
        ReviewStatus::Rejected
    );
    let preview = retry.preview_suggestion(change).unwrap();
    edit(&mut retry, accept);
    assert_eq!(retry.document().sections, preview.sections);
    assert_eq!(
        kinds(retry.document()),
        vec![BlockKind::Paragraph(format!("b{suffix}"))]
    );
    assert_eq!(
        retry.document().tracked_changes[0].status,
        ReviewStatus::Accepted
    );
}

#[test]
fn h06_proposal_identity_cannot_collide_with_proposed_object() {
    let mut e = engine();
    let before = e.document().clone();
    let op = Operation::Suggest {
        id: ObjectId(3),
        operations: vec![Operation::InsertBlock {
            section: ObjectId(2),
            index: 0,
            block: Block::new(ObjectId(3), BlockKind::Paragraph("p".into())),
        }],
    };
    assert_eq!(
        e.apply(before.revision, &[op], provenance()),
        Err(Error::DuplicateId(ObjectId(3)))
    );
    assert_eq!(e.document(), &before);
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(4),
            operations: vec![Operation::InsertBlock {
                section: ObjectId(2),
                index: 0,
                block: Block::new(ObjectId(3), BlockKind::Paragraph("p".into())),
            }],
        },
    );
    edit(
        &mut e,
        Operation::Accept {
            change: ObjectId(4),
        },
    );
    assert_eq!(
        e.document().block(ObjectId(3)).unwrap().kind.text(),
        Some("p")
    );
}

#[test]
fn h05_history_limit_counts_committed_batches_and_resets_on_reopen() {
    let mut seed = engine();
    paragraph(&mut seed, 3, "初稿");
    let limits = Limits {
        max_revisions: 2,
        ..Limits::default()
    };
    let original = seed.document();
    let mut e = Engine::open(original.clone(), limits).unwrap();
    let batch = [
        Operation::ReplaceText {
            object: ObjectId(3),
            range: 0.."初".len(),
            text: "最終".into(),
        },
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "Title".into(),
        },
    ];
    let preview = e.preview(original.revision, &batch, &provenance()).unwrap();
    assert_eq!(e.history().len(), 1);
    e.apply(original.revision, &batch, provenance()).unwrap();
    assert_eq!(e.history().len(), 2);
    assert_eq!(e.history().last(), Some(&preview));

    let next = [Operation::ApplyStyle {
        object: ObjectId(3),
        style: "Body".into(),
    }];
    let revision = e.document().revision;
    assert_eq!(
        e.preview(revision, &next, &provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(
        e.apply(revision, &next, provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.history().len(), 2);
    assert_eq!(&e.history()[0].document, original);
    assert_eq!(&e.history()[1], &preview);

    let mut reopened = Engine::open(e.document().clone(), limits).unwrap();
    assert_eq!(reopened.history().len(), 1);
    reopened.apply(revision, &next, provenance()).unwrap();
    let block = reopened.document().block(ObjectId(3)).unwrap();
    assert_eq!(block.kind.text(), Some("最終稿"));
    assert_eq!(block.style, "Body");
    assert_eq!(reopened.document().revision, RevisionId(revision.0 + 1));
}

#[test]
fn h10_review_and_batch_budgets_include_empty_table_cells_before_preview() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::Table(Table::new(vec![vec![String::new()]]).unwrap()),
    );
    let before = e.document().clone();
    // Each valid table has 16K empty cells. Their structure still consumes
    // budget even though the text payload is zero bytes.
    let table = Table {
        rows: vec![vec![String::new(); 128]; 128],
    };
    let operations = vec![
        Operation::ReplaceTable {
            object: ObjectId(3),
            table
        };
        3
    ];
    assert_eq!(
        e.preview(before.revision, &operations, &provenance()),
        Err(Error::LimitExceeded)
    );
    assert_eq!(
        e.apply(
            before.revision,
            &[Operation::Suggest {
                id: ObjectId(4),
                operations
            }],
            provenance()
        ),
        Err(Error::LimitExceeded)
    );
    assert_eq!(e.document(), &before);
}
#[test]
fn h10_proposal_shape_and_total_payload_are_checked_before_the_trial() {
    let original = engine().document().clone();
    let limits = Limits {
        max_bytes: 256,
        max_operations: 2,
        ..Limits::default()
    };
    let mut e = Engine::open(original.clone(), limits).unwrap();
    let text = |bytes| Operation::ReplaceText {
        object: ObjectId(99),
        range: 0..0,
        text: "x".repeat(bytes),
    };
    // The occupied ID detects whether the trial was reached. Its first
    // operation also targets a missing block, so it must never be replayed.
    let id = original.sections[0].id;
    for (operations, error) in [
        (vec![], Error::InvalidReview),
        (vec![text(1); 3], Error::InvalidReview),
        (
            vec![text(257), Operation::Reject { change: id }],
            Error::InvalidReview,
        ),
        (vec![text(128), text(129)], Error::LimitExceeded),
        (vec![text(128), text(128)], Error::DuplicateId(id)),
    ] {
        let proposal = Operation::Suggest { id, operations };
        assert_eq!(
            e.apply(original.revision, &[proposal], provenance()),
            Err(error)
        );
        assert_eq!(e.document(), &original);
        assert_eq!(e.history().len(), 1);
    }
}

fn md_roundtrip(input: &str) -> (ImportResult, String, ImportResult) {
    let imported = import_text(Format::Markdown, input);
    let output = export(Format::Markdown, &imported.document, Limits::default()).unwrap();
    let reopened = import_text(Format::Markdown, &output.text);
    assert!(
        iter_kinds(&reopened.document).eq(iter_kinds(&imported.document)),
        "import->export->import changed structure for {input:?} via {:?}\nreopened: {:?}\nimported: {:?}",
        output.text,
        kinds(&reopened.document),
        kinds(&imported.document)
    );
    assert!(reopened.warnings.is_empty(), "{:?}", reopened.warnings);
    (imported, output.text, reopened)
}
#[track_caller]
fn assert_literal_ordered_run(doc: &ImportResult, input: &str, lines: &[usize]) {
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::Paragraph(input.into())],
        "{input:?}"
    );
    assert_eq!(warned_lines(doc), lines, "{input:?}");
}
fn warned_lines(doc: &ImportResult) -> Vec<usize> {
    assert!(doc
        .warnings
        .iter()
        .all(|w| w.kind == WarningKind::UnsupportedSyntax && w.object.is_none()));
    doc.warnings.iter().map(|w| w.line.unwrap()).collect()
}
#[test]
fn h09_unsupported_inline_markup_keeps_escapes_only_on_its_own_paragraph_line() {
    for literal in [
        r"[資料](x) \*",
        r"\# **太字**",
        r"<tag> \_",
        r"| a \| b |",
        r"文 \! _note_",
    ] {
        let input = format!("\\# 見出し\n{literal}\n\\- 文");
        let (doc, _, _) = md_roundtrip(&input);
        assert_eq!(warned_lines(&doc), vec![2]);
        assert_eq!(
            kinds(&doc.document),
            vec![BlockKind::Paragraph(format!("# 見出し\n{literal}\n- 文"))]
        );
    }

    // Whitespace alone also triggers a warning. The escaped punctuation on
    // those lines must still decode when reading Writer's own output.
    let doc = import_text(Format::Markdown, " \\#\nA\\.  \n末尾\\\\");
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::Paragraph(" #\nA.  \n末尾\\".into())]
    );
}

#[test]
fn h09_ordered_list_non_one_start_is_kept_literally_not_renumbered() {
    // Regression: "9. item" used to import as List{ordered} and export "1. item".
    let (doc, text, reopened) = md_roundtrip("9. item");
    assert_literal_ordered_run(&doc, "9. item", &[1]);
    assert_eq!(text, "9\\. item");
    assert_ne!(text, "1. item");
    assert_eq!(
        kinds(&reopened.document),
        vec![BlockKind::Paragraph("9. item".into())]
    );
    for (input, lines) in [
        ("0. zero", &[1][..]),
        ("01. leading zero", &[1]),
        ("2. b\n3. c", &[1, 2]),
    ] {
        let doc = import_text(Format::Markdown, input);
        assert_literal_ordered_run(&doc, input, lines);
    }
}
#[test]
fn ordered_item_limit_applies_only_after_the_entire_run_is_classified() {
    let limits = Limits {
        max_objects: 9,
        ..Limits::default()
    };
    let read = |text: &str| {
        let mut calls = 0;
        let result = import(
            Format::Markdown,
            text,
            DocumentId(ObjectId(100)),
            || {
                calls += 1;
                Ok(ObjectId(calls))
            },
            limits,
            provenance(),
        );
        (result, calls)
    };

    let exact = (1..=limits.max_objects)
        .map(|i| format!("{i}. 行{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (doc, calls) = read(&exact);
    let doc = doc.unwrap();
    assert_eq!(calls, 2); // One section and one list.
    assert!(doc.warnings.is_empty());
    assert_eq!(
        kinds(&doc.document),
        [BlockKind::List {
            ordered: true,
            items: (1..=limits.max_objects).map(|i| format!("行{i}")).collect(),
        }]
    );

    let over = format!("{exact}\n10. 行10");
    assert_eq!(read(&over), (Err(Error::LimitExceeded), 1));

    // A late numbering gap turns the whole run into one literal paragraph.
    // Returning as soon as the tenth marker is seen would lose this fallback.
    let gap = format!("{over}\n12. 行12");
    let (literal, calls) = read(&gap);
    let literal = literal.unwrap();
    assert_eq!(calls, 2);
    assert_eq!(warned_lines(&literal), (1..=11).collect::<Vec<_>>());
    assert_eq!(kinds(&literal.document), [BlockKind::Paragraph(gap)]);
    let output = export(Format::Markdown, &literal.document, limits).unwrap();
    let (reopened, _) = read(&output.text);
    let reopened = reopened.unwrap();
    assert!(reopened.warnings.is_empty());
    assert_eq!(kinds(&reopened.document), kinds(&literal.document));
}

#[test]
fn h09_ordered_list_gaps_and_resumed_numbering_are_not_lost() {
    let input = "1. a\n2. b\n4. c";
    let (doc, text, _) = md_roundtrip(input);
    assert_literal_ordered_run(&doc, input, &[1, 2, 3]);
    assert!(text.contains(r"4\. c"));

    // CommonMark keeps same-type items together across blank lines. The flat
    // model retains the items but cannot retain loose-list presentation.
    let (doc, text, _) = md_roundtrip(
        "1. a

2. b
3. c",
    );
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::List {
            ordered: true,
            items: vec!["a".into(), "b".into(), "c".into()],
        }]
    );
    assert_eq!(
        doc.warnings,
        vec![UnsupportedWarning {
            kind: WarningKind::StructuralLoss,
            line: None,
            object: None,
        }]
    );
    assert_eq!(
        text,
        "1. a
2. b
3. c"
    );
}

#[test]
fn h08_canonical_ordered_lists_still_roundtrip_exactly() {
    let input = (1..=1000)
        .map(|n| format!("{n}. item {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let (doc, text, _) = md_roundtrip(&input);
    assert!(doc.warnings.is_empty());
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::List {
            ordered: true,
            items: (1..=1000).map(|n| format!("item {n}")).collect(),
        }]
    );
    assert_eq!(text, input);
    // Inline-unsupported items in a canonical list keep exact line numbers.
    let doc = import_text(Format::Markdown, "intro\n\n1. a\n2. **b**");
    assert_eq!(warned_lines(&doc), vec![4]);
}
#[test]
fn h09_ordered_list_keeps_late_noncanonical_markers_after_width_change() {
    let prefix = (1..=99).map(|n| format!("{n}. 項目\n")).collect::<String>();
    for marker in ["0100.", "000000100.", "999999999.", "100)"] {
        let input = format!("{prefix}{marker} 百\n101. 次");
        let doc = import_text(Format::Markdown, &input);
        assert_eq!(kinds(&doc.document), vec![BlockKind::Paragraph(input)]);
        assert_eq!(warned_lines(&doc), (1..=101).collect::<Vec<_>>());
    }
}
#[test]
fn h10_digit_strings_beyond_commonmark_marker_width_stay_literal_without_overflow() {
    for number in [
        u64::MAX.to_string(),
        (u128::from(u64::MAX) + 1).to_string(),
        usize::MAX.to_string(),
        "9".repeat(400),
    ] {
        let input = format!(
            "{number}. 巨大
1. next"
        );
        let (doc, text, _) = md_roundtrip(&input);
        assert_eq!(
            kinds(&doc.document),
            vec![
                BlockKind::Paragraph(format!("{number}. 巨大")),
                BlockKind::List {
                    ordered: true,
                    items: vec!["next".into()],
                },
            ]
        );
        assert!(doc.warnings.is_empty());
        assert!(text.starts_with(&format!(r"{number}\. 巨大")));
    }
}

#[test]
fn h10_ordered_marker_width_controls_paragraph_boundaries() {
    for delimiter in ['.', ')'] {
        let last_marker = format!("999999999{delimiter} 終");
        let doc = import_text(Format::Markdown, &format!("前文\n{last_marker}"));
        assert_eq!(
            kinds(&doc.document),
            vec![
                BlockKind::Paragraph("前文".into()),
                BlockKind::Paragraph(last_marker),
            ]
        );
        assert_eq!(warned_lines(&doc), vec![2]);

        // Width, not numeric value, decides whether the line breaks the paragraph.
        for digits in ["1000000000", "0000000001"] {
            let input = format!("前文\n{digits}{delimiter} 続き");
            let doc = import_text(Format::Markdown, &input);
            assert_eq!(kinds(&doc.document), vec![BlockKind::Paragraph(input)]);
            assert!(doc.warnings.is_empty());
        }
    }
}

#[test]
fn h09_repeated_number_after_blank_is_not_a_restart() {
    let input = "1. a\n\n1. b";
    let imported = import_text(Format::Markdown, input);
    assert_literal_ordered_run(&imported, input, &[1, 3]);

    let output = export(Format::Markdown, &imported.document, Limits::default()).unwrap();
    let expected = [r"1\. a", r"1\. b"].join("\n\n");
    assert_eq!(output.text, expected);
    assert!(output
        .warnings
        .iter()
        .any(|warning| warning.kind == WarningKind::StructuralLoss));

    let reopened = import_text(Format::Markdown, &output.text);
    assert_eq!(
        kinds(&reopened.document),
        vec![
            BlockKind::Paragraph("1. a".into()),
            BlockKind::Paragraph("1. b".into()),
        ]
    );
    assert!(reopened.warnings.is_empty());
}
#[test]
fn h09_restart_after_a_real_block_boundary_starts_a_new_list() {
    let input = "1. first

# Next

1. restarted";
    let (doc, _, _) = md_roundtrip(input);
    assert_eq!(
        kinds(&doc.document),
        vec![
            BlockKind::List {
                ordered: true,
                items: vec!["first".into()],
            },
            BlockKind::Heading {
                level: 1,
                text: "Next".into(),
            },
            BlockKind::List {
                ordered: true,
                items: vec!["restarted".into()],
            },
        ]
    );
    assert!(doc.warnings.is_empty());
}

#[test]
fn h09_nested_ordered_content_is_preserved_as_one_literal_run() {
    let input = "1. parent\n  - child\n2. sibling";
    let imported = import_text(Format::Markdown, input);
    assert_literal_ordered_run(&imported, input, &[1, 2, 3]);

    let output = export(Format::Markdown, &imported.document, Limits::default()).unwrap();
    let reopened = import_text(Format::Markdown, &output.text);
    assert_eq!(kinds(&reopened.document), kinds(&imported.document));
    assert_eq!(warned_lines(&reopened), vec![2]);
}
#[test]
fn h09_multiline_ordered_item_is_not_split_into_false_blocks() {
    let input = "1. first
continued text
2. second";
    let (doc, _, _) = md_roundtrip(input);
    assert_literal_ordered_run(&doc, input, &[1, 2, 3]);
}

#[test]
fn h09_alternate_ordered_delimiter_is_preserved_with_line_warnings() {
    let input = "1) first
2) second";
    let (doc, _, _) = md_roundtrip(input);
    assert_literal_ordered_run(&doc, input, &[1, 2]);
}

#[test]
fn h09_empty_ordered_item_roundtrips_without_inventing_text() {
    let (doc, text, _) = md_roundtrip(
        "1.
2. second",
    );
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::List {
            ordered: true,
            items: vec!["".into(), "second".into()],
        }]
    );
    assert_eq!(
        text,
        "1.
2. second"
    );
}

#[test]
fn h08_markdown_list_and_quote_writers_keep_empty_lines_and_literal_punctuation() {
    let mut e = engine();
    for (id, ordered) in [(3, true), (4, false)] {
        insert(
            &mut e,
            id,
            BlockKind::List {
                ordered,
                items: vec![String::new(), r"波*\.".into(), String::new()],
            },
        );
    }
    insert(&mut e, 5, BlockKind::Quote("波*\n\n[末]".into()));
    let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
    let expected = [
        "1.",
        r"2. 波\*\\\.",
        "3.",
        "",
        "- ",
        r"- 波\*\\\.",
        "- ",
        "",
        r"> 波\*",
        "> ",
        r"> \[末\]",
    ]
    .join("\n");
    assert_eq!(output.text, expected);
    assert_eq!(output.warnings.len(), 1);
    assert_eq!(output.warnings[0].kind, WarningKind::NativeMetadata);
    let reopened = import_text(Format::Markdown, &output.text);
    assert!(reopened.warnings.is_empty());
    assert_eq!(kinds(&reopened.document), kinds(e.document()));
}

#[test]
fn h10_markdown_list_budget_includes_markers_and_escaped_punctuation() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::List {
            ordered: true,
            items: vec!["*".repeat(256)],
        },
    );
    let expected = format!("1. {}", r"\*".repeat(256));
    let mut limits = Limits {
        max_bytes: expected.len(),
        ..Limits::default()
    };
    assert_eq!(
        export(Format::Markdown, e.document(), limits).unwrap().text,
        expected
    );
    limits.max_bytes -= 1;
    e.document().validate(limits).unwrap();
    assert_eq!(
        export(Format::Markdown, e.document(), limits),
        Err(Error::LimitExceeded)
    );
}

#[test]
fn h09_ordered_item_leading_whitespace_warns_before_structural_loss() {
    let mut missing_warnings = vec![];
    for item in [" a", "\ta", "  a", " "] {
        let mut e = engine();
        insert(
            &mut e,
            3,
            BlockKind::List {
                ordered: true,
                items: vec![item.into(), "next".into()],
            },
        );
        let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
        assert_eq!(output.text, format!("1. {item}\n2. next"));
        let reopened = import_text(Format::Markdown, &output.text);
        assert_eq!(
            kinds(&reopened.document),
            vec![BlockKind::Paragraph(output.text.clone())],
            "conservative import must retain the exported source for {item:?}"
        );
        if !output.warnings.iter().any(|warning| {
            warning.kind == WarningKind::StructuralLoss && warning.object == Some(ObjectId(3))
        }) {
            missing_warnings.push(item);
        }
    }
    assert!(
        missing_warnings.is_empty(),
        "ordered items lost list structure without an export warning: {missing_warnings:?}"
    );
}

#[test]
fn h09_markdown_list_item_line_breaks_warn_before_structural_loss() {
    for ordered in [false, true] {
        for line_break in ["\n", "\r", "\r\n"] {
            let mut e = engine();
            insert(
                &mut e,
                3,
                BlockKind::List {
                    ordered,
                    items: vec![format!("日本語{line_break}🌊"), "next".into()],
                },
            );
            let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
            let reopened = import_text(Format::Markdown, &output.text);
            assert_ne!(kinds(&reopened.document), kinds(e.document()));
            assert!(
                output.warnings.iter().any(|warning| {
                    warning.kind == WarningKind::StructuralLoss
                        && warning.object == Some(ObjectId(3))
                }),
                "ordered={ordered}, line break={line_break:?}"
            );
        }
    }
}

#[test]
fn h09_markdown_warns_when_spacing_keeps_escaped_punctuation_literal() {
    for kind in [
        BlockKind::Heading {
            level: 2,
            text: " *".into(),
        },
        BlockKind::Quote("通常\n\t[引用]".into()),
        BlockKind::List {
            ordered: false,
            items: vec![" #".into()],
        },
        BlockKind::List {
            ordered: true,
            items: vec!["文末.  ".into()],
        },
    ] {
        let mut e = engine();
        insert(&mut e, 3, kind);
        let out = export(Format::Markdown, e.document(), Limits::default()).unwrap();
        let read = import_text(Format::Markdown, &out.text);
        assert_ne!(kinds(&read.document), kinds(e.document()));
        assert_eq!(out.warnings[0].kind, WarningKind::NativeMetadata);
        assert_eq!(
            &out.warnings[1..],
            &[UnsupportedWarning {
                kind: WarningKind::StructuralLoss,
                line: None,
                object: Some(ObjectId(3)),
            }],
            "{:?}",
            out.text
        );
    }

    // Whitespace and punctuation on different lines or items do not interact.
    for kind in [
        BlockKind::Heading {
            level: 2,
            text: " 本文".into(),
        },
        BlockKind::Quote(" 通常\n*".into()),
        BlockKind::List {
            ordered: false,
            items: vec![" 本文".into(), "#".into()],
        },
        BlockKind::List {
            ordered: true,
            items: vec!["本文  ".into(), ".".into()],
        },
    ] {
        let mut e = engine();
        insert(&mut e, 3, kind);
        let out = export(Format::Markdown, e.document(), Limits::default()).unwrap();
        let read = import_text(Format::Markdown, &out.text);
        assert_eq!(kinds(&read.document), kinds(e.document()));
        assert_eq!(out.warnings.len(), 1);
    }
}

#[test]
fn h08_representable_list_items_do_not_gain_structural_loss_warnings() {
    for (ordered, item) in [
        (true, "a"),
        (true, ""),
        (true, "a "),
        (false, " a"),
        (false, "\ta"),
    ] {
        let mut e = engine();
        insert(
            &mut e,
            3,
            BlockKind::List {
                ordered,
                items: vec![item.into(), "next".into()],
            },
        );
        let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
        assert!(!output
            .warnings
            .iter()
            .any(|warning| warning.kind == WarningKind::StructuralLoss));
        let reopened = import_text(Format::Markdown, &output.text);
        assert_eq!(kinds(&reopened.document), kinds(e.document()));
    }
}

#[test]
fn h09_adjacent_ordered_model_blocks_report_unrepresentable_restart() {
    let mut e = engine();
    insert(
        &mut e,
        3,
        BlockKind::List {
            ordered: true,
            items: vec!["first".into()],
        },
    );
    insert(
        &mut e,
        4,
        BlockKind::List {
            ordered: true,
            items: vec!["restarted".into()],
        },
    );
    let output = export(Format::Markdown, e.document(), Limits::default()).unwrap();
    assert_eq!(
        output.text,
        "1. first

1. restarted"
    );
    assert!(output.warnings.iter().any(|warning| {
        warning.kind == WarningKind::StructuralLoss && warning.object == Some(ObjectId(4))
    }));
}

#[test]
fn h09_mixed_ordered_unordered_runs_keep_every_number() {
    let input = "1. a\n- b\n2. c\n* d\n1. e\n2. f";
    let (doc, text, _) = md_roundtrip(input);
    assert_eq!(
        kinds(&doc.document),
        vec![
            BlockKind::List {
                ordered: true,
                items: vec!["a".into()],
            },
            BlockKind::List {
                ordered: false,
                items: vec!["b".into()],
            },
            BlockKind::Paragraph("2. c".into()),
            BlockKind::List {
                ordered: false,
                items: vec!["d".into()],
            },
            BlockKind::List {
                ordered: true,
                items: vec!["e".into(), "f".into()],
            },
        ]
    );
    assert_eq!(warned_lines(&doc), vec![3]);
    assert_eq!(text, "1. a\n\n- b\n\n2\\. c\n\n- d\n\n1. e\n2. f");
}
#[test]
fn h08_escaped_trailing_backslashes_roundtrip_without_becoming_hard_breaks() {
    for count in 1..=6 {
        let text = format!("記号*{}", "\\".repeat(count));
        let mut e = engine();
        for (i, kind) in [
            BlockKind::Heading {
                level: 2,
                text: text.clone(),
            },
            BlockKind::Quote(text.clone()),
            BlockKind::List {
                ordered: true,
                items: vec![text.clone()],
            },
            BlockKind::List {
                ordered: false,
                items: vec![text.clone()],
            },
            BlockKind::Paragraph(text),
        ]
        .into_iter()
        .enumerate()
        {
            insert(&mut e, i as u64 + 3, kind);
        }
        let out = export(Format::Markdown, e.document(), Limits::default()).unwrap();
        let read = import_text(Format::Markdown, &out.text);
        assert_eq!(kinds(&read.document), kinds(e.document()), "{count}");
        assert!(read.warnings.is_empty());

        // An unpaired final backslash can still mean a hard line break.
        let literal = format!("行末{}", "\\".repeat(2 * count - 1));
        let read = import_text(Format::Markdown, &format!("> {literal}\n> 次"));
        assert_eq!(warned_lines(&read), vec![1]);
        assert_eq!(
            kinds(&read.document),
            vec![BlockKind::Quote(format!("{literal}\n次"))]
        );
    }
}

#[test]
fn h08_escaped_list_markers_are_text_not_lists() {
    let (doc, text, _) = md_roundtrip("9\\. not a list");
    assert!(doc.warnings.is_empty());
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::Paragraph("9. not a list".into())]
    );
    assert_eq!(text, "9\\. not a list");
    let (doc, text, _) = md_roundtrip("- 9\\. inside item\n- \\- dash");
    assert!(doc.warnings.is_empty());
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::List {
            ordered: false,
            items: vec!["9. inside item".into(), "- dash".into()],
        }]
    );
    assert_eq!(text, "- 9\\. inside item\n- \\- dash");
}
#[test]
fn h10_oversized_unordered_lists_fail_before_requesting_a_block_id() {
    let limits = Limits {
        max_objects: 9,
        ..Limits::default()
    };
    for marker in ["- ", "+ ", "* "] {
        let read = |count, calls: &mut u64| {
            import(
                Format::Markdown,
                &vec![marker; count].join("\n"),
                DocumentId(ObjectId(1)),
                || {
                    *calls += 1;
                    Ok(ObjectId(*calls + 1))
                },
                limits,
                provenance(),
            )
        };
        let mut calls = 0;
        let exact = read(limits.max_objects, &mut calls).unwrap();
        assert_eq!(calls, 2);
        assert_eq!(
            kinds(&exact.document),
            vec![BlockKind::List {
                ordered: false,
                items: vec![String::new(); limits.max_objects],
            }]
        );

        let mut calls = 0;
        assert_eq!(
            read(limits.max_objects + 1, &mut calls),
            Err(Error::LimitExceeded)
        );
        assert_eq!(calls, 1, "only the section needs an ID");
    }
}

#[test]
fn h10_japanese_ordered_items_keep_numbers() {
    let (doc, text, _) = md_roundtrip("1. 日本語\n2. 項目🌊");
    assert!(doc.warnings.is_empty());
    assert_eq!(text, "1. 日本語\n2. 項目🌊");
    let (doc, text, _) = md_roundtrip("3. 第三項目\n4. 続き");
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::Paragraph("3. 第三項目\n4. 続き".into())]
    );
    assert_eq!(warned_lines(&doc), vec![1, 2]);
    assert_eq!(text, "3\\. 第三項目\n4\\. 続き");
    // Full-width digits are not list markers in the subset.
    let (doc, _, _) = md_roundtrip("１. 全角");
    assert!(doc.warnings.is_empty());
    assert_eq!(
        kinds(&doc.document),
        vec![BlockKind::Paragraph("１. 全角".into())]
    );
}
#[test]
fn h10_markdown_import_stops_requesting_ids_at_the_last_available_block() {
    // Allow the nine default styles. The document and its section leave seven
    // block IDs, including a single ID for the two-item list.
    let limits = Limits {
        max_objects: 9,
        ..Limits::default()
    };
    let read = |text: &str, available| {
        let mut calls = 0;
        let result = import(
            Format::Markdown,
            text,
            DocumentId(ObjectId(1)),
            || {
                calls += 1;
                if calls > available {
                    return Err(Error::Unavailable);
                }
                Ok(ObjectId(calls + 1))
            },
            limits,
            provenance(),
        );
        (result, calls)
    };
    let text = "a\n\nb\n\nc\n\nd\n\ne\n\nf\n\n1. 春\n2. 夏";
    let (result, calls) = read(text, 8);
    let doc = result.unwrap().document;
    assert_eq!(calls, 8);
    assert_eq!(doc.issued_ids.len(), limits.max_objects);
    let blocks = &doc.sections[0].blocks;
    assert_eq!(blocks.len(), 7);
    assert_eq!(blocks[6].id, ObjectId(9));
    assert_eq!(
        blocks[6].kind,
        BlockKind::List {
            ordered: true,
            items: vec!["春".into(), "夏".into()],
        }
    );

    // An unavailable final ID is distinct from an over-budget eighth block.
    assert_eq!(read(text, 7), (Err(Error::Unavailable), 8));
    assert_eq!(
        read(&format!("{text}\n\n# Next"), 8),
        (Err(Error::LimitExceeded), 8)
    );
}
#[test]
fn h09_import_export_import_never_drops_an_ordered_number() {
    for input in [
        "5. a",
        "1. a\n3. b",
        "intro\n7. x",
        "# 見出し\n\n10. 十\n11. 十一",
        "> quote\n\n42. answer **bold**",
    ] {
        let (doc, text, _) = md_roundtrip(input);
        for line in input.lines() {
            let n = line.bytes().take_while(u8::is_ascii_digit).count();
            if n > 0 && line[n..].starts_with(". ") {
                assert!(
                    text.contains(&line[..n]),
                    "number {} lost: {input:?} -> {text:?}",
                    &line[..n]
                );
            }
        }
        assert!(!kinds(&doc.document).is_empty());
    }
}

#[test]
fn h10_import_checks_document_and_initial_capacity_before_requesting_ids() {
    let id = DocumentId(ObjectId(1));
    let initial = Document::new(id, RevisionId(1), String::new()).unwrap();
    let required = initial.styles.len().max(3);
    let limits = Limits {
        max_objects: required,
        ..Limits::default()
    };
    for format in [Format::PlainText, Format::Markdown] {
        for (document, capacity, expected) in [
            (DocumentId(ObjectId(0)), required, Error::InvalidId),
            (DocumentId(ObjectId(u64::MAX)), required, Error::InvalidId),
            (id, 1, Error::LimitExceeded),
            (id, required - 1, Error::LimitExceeded),
        ] {
            let mut calls = 0;
            let result = import(
                format,
                "本文",
                document,
                || {
                    calls += 1;
                    Err(Error::Unavailable)
                },
                Limits {
                    max_objects: capacity,
                    ..limits
                },
                provenance(),
            );
            assert_eq!(calls, 0);
            assert_eq!(result, Err(expected));
        }
        // A valid document still propagates allocation failures immediately.
        for fail_on in [1, 2] {
            let mut calls = 0;
            let result = import(
                format,
                "本文",
                id,
                || {
                    calls += 1;
                    if calls == fail_on {
                        Err(Error::Unavailable)
                    } else {
                        Ok(ObjectId(calls + 1))
                    }
                },
                limits,
                provenance(),
            );
            assert_eq!(result, Err(Error::Unavailable));
            assert_eq!(calls, fail_on);
        }
    }
}
