use super::*;
use WarningKind::{NativeMetadata, StructuralLoss, UnsupportedBlock};

// The caller sees the loss inventory before writing. Check every warning,
// including the affected native ID, independently of the reimported document.
fn roundtrip(doc: &Document, losses: &[(WarningKind, u64)]) -> Document {
    let output = export(Format::Markdown, doc, Limits::default()).unwrap();
    let mut expected = vec![UnsupportedWarning {
        kind: NativeMetadata,
        line: None,
        object: None,
    }];
    expected.extend(losses.iter().map(|(kind, id)| UnsupportedWarning {
        kind: kind.clone(),
        line: None,
        object: Some(ObjectId(*id)),
    }));
    assert_eq!(output.warnings, expected);
    let reopened = import_text(Format::Markdown, &output.text);
    assert!(reopened.warnings.is_empty(), "{:?}", reopened.warnings);
    reopened.document
}

#[test]
fn block_kinds_survive_but_custom_formatting_and_page_layout_reset() {
    let mut doc = import_text(Format::Markdown, include_str!("fixtures/bilingual.md")).document;
    doc.settings = Settings {
        columns: 2,
        landscape: true,
    };
    doc.styles.insert(
        "Emphasis".into(),
        Style {
            parent: Some("Title".into()),
            formatting: Formatting {
                bold: None,
                italic: Some(true),
                size_points: Some(24),
            },
        },
    );
    for block in &mut doc.sections[0].blocks {
        block.style = "Emphasis".into();
    }
    assert_eq!(
        doc.effective_style("Emphasis").unwrap(),
        Formatting {
            bold: Some(true),
            italic: Some(true),
            size_points: Some(24)
        }
    );

    let reopened = roundtrip(&doc, &[]);
    assert_eq!(kinds(&reopened), kinds(&doc));
    assert_eq!(reopened.settings, Settings::default());
    assert!(!reopened.styles.contains_key("Emphasis"));
    let styles: Vec<_> = reopened.sections[0]
        .blocks
        .iter()
        .map(|b| b.style.as_str())
        .collect();
    assert_eq!(
        styles,
        ["Heading1", "Body", "Heading2", "Body", "Body", "Quote", "Code"]
    );
    assert_eq!(
        reopened.effective_style("Body").unwrap(),
        Formatting::default()
    );
}

#[test]
fn native_metadata_and_review_markup_do_not_become_body_text() {
    let mut e = engine();
    paragraph(&mut e, 40, "本文");
    edit(
        &mut e,
        Operation::SetMetadata(Metadata {
            title: "題名".into(),
            language: "ja-JP".into(),
        }),
    );
    edit(
        &mut e,
        Operation::AddComment {
            id: ObjectId(41),
            object: ObjectId(40),
            message: message("コメント"),
        },
    );
    edit(
        &mut e,
        Operation::Suggest {
            id: ObjectId(42),
            operations: vec![Operation::ReplaceText {
                object: ObjectId(40),
                range: 0.."本文".len(),
                text: "提案".into(),
            }],
        },
    );

    let reopened = roundtrip(e.document(), &[]);
    assert_eq!(kinds(&reopened), [BlockKind::Paragraph("本文".into())]);
    assert!(reopened.metadata.title.is_empty());
    assert_eq!(reopened.metadata.language, "en-US");
    assert!(reopened.comments.is_empty());
    assert!(reopened.tracked_changes.is_empty());
    assert!(reopened.block(ObjectId(40)).is_none());
}

#[test]
fn unsupported_blocks_keep_text_but_lose_structure_and_reference_bindings() {
    use BlockKind::Paragraph;
    let mut e = engine();
    let reference = Reference {
        resource: ObjectId(90),
        revision: Some(RevisionId(7)),
        object: Some(ObjectId(91)),
        label: "出典".into(),
        locator: Some("page 3".into()),
    };
    insert(
        &mut e,
        40,
        BlockKind::Table(
            Table::new(vec![
                vec!["A".into(), "B".into()],
                vec!["C".into(), "D".into()],
            ])
            .unwrap(),
        ),
    );
    insert(&mut e, 41, BlockKind::Citation(reference.clone()));
    insert(&mut e, 42, BlockKind::LinkedReference(reference.clone()));
    insert(
        &mut e,
        43,
        BlockKind::Figure {
            alt: "図".into(),
            source: Some(reference),
        },
    );

    let reopened = roundtrip(
        e.document(),
        &[
            (UnsupportedBlock, 40),
            (UnsupportedBlock, 41),
            (UnsupportedBlock, 42),
            (UnsupportedBlock, 43),
        ],
    );
    let blocks = kinds(&reopened);
    let [Paragraph(table), Paragraph(citation), Paragraph(link), Paragraph(figure)] =
        blocks.as_slice()
    else {
        panic!("expected four text fallbacks, got {blocks:?}");
    };
    assert_eq!(table, "A\tB\nC\tD");
    assert_eq!(
        citation,
        "出典 [resource:90 revision:Some(7) object:Some(91)] page 3"
    );
    assert_eq!(link, citation);
    assert!(figure.starts_with("図 ") && figure.contains("出典") && figure.contains("page 3"));
}

#[test]
fn section_boundaries_and_unrepresentable_blocks_have_explicit_fallbacks() {
    let mut e = engine();
    insert(
        &mut e,
        40,
        BlockKind::Heading {
            level: 2,
            text: "two\nlines".into(),
        },
    );
    insert(
        &mut e,
        41,
        BlockKind::Code {
            language: "bad`tag".into(),
            text: "code".into(),
        },
    );
    paragraph(&mut e, 42, "first\n\nsecond");
    paragraph(&mut e, 43, "");
    insert(
        &mut e,
        44,
        BlockKind::List {
            ordered: false,
            items: vec![],
        },
    );
    insert(
        &mut e,
        45,
        BlockKind::List {
            ordered: false,
            items: vec!["item\ncontinuation".into()],
        },
    );
    edit(
        &mut e,
        Operation::InsertSection {
            id: ObjectId(46),
            index: 1,
            title: "付録".into(),
        },
    );

    let reopened = roundtrip(
        e.document(),
        &[
            (StructuralLoss, 40), // multiline heading becomes a paragraph
            (StructuralLoss, 41), // invalid fence language loses the code block
            (StructuralLoss, 42), // internal blank line splits the paragraph
            (StructuralLoss, 43), // empty paragraph disappears
            (StructuralLoss, 44), // empty list disappears
            (StructuralLoss, 45), // continuation leaves the list
            (StructuralLoss, 46), // section title becomes body text
        ],
    );
    assert_eq!(reopened.sections.len(), 1);
    assert!(reopened.sections[0].title.is_empty());
    assert_eq!(
        kinds(&reopened),
        [
            BlockKind::Paragraph("two\nlines".into()),
            BlockKind::Paragraph("code".into()),
            BlockKind::Paragraph("first".into()),
            BlockKind::Paragraph("second".into()),
            BlockKind::List {
                ordered: false,
                items: vec!["item".into()]
            },
            BlockKind::Paragraph("continuation".into()),
            BlockKind::Paragraph("付録".into()),
        ]
    );
}

#[test]
fn unsupported_markdown_formatting_roundtrips_as_literal_text() {
    for source in [
        "**太字**",
        "_italic_",
        "`inline code`",
        "[link](target)",
        "![image](source)",
        "<em>html</em>",
        "| cell |",
        "---",
    ] {
        let (imported, exported, _) = md_roundtrip(source);
        assert_eq!(warned_lines(&imported), [1], "{source}");
        assert_eq!(
            kinds(&imported.document),
            [BlockKind::Paragraph(source.into())]
        );
        assert_ne!(
            exported, source,
            "expected escaped punctuation for {source}"
        );
    }
}
