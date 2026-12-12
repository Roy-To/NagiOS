use super::*;

// One actor and one native snapshot, only for exercising the host store seam.
// There is no disk format or durable provider in Writer Core.
#[derive(Default)]
struct SnapshotStore(Option<Document>);

impl SnapshotStore {
    fn reopen(&self, id: DocumentId) -> Engine {
        Engine::open(self.open(id, actor()).unwrap(), Limits::default()).unwrap()
    }

    fn current(&self, id: DocumentId, caller: Actor) -> Result<&Document, Error> {
        if caller != actor() {
            return Err(Error::PermissionDenied);
        }
        self.0
            .as_ref()
            .filter(|doc| doc.id == id)
            .ok_or(Error::MissingObject(id.0))
    }
}

impl DocumentStore for SnapshotStore {
    fn create(&mut self, doc: &Document, caller: Actor) -> Result<(), Error> {
        if caller != actor() {
            return Err(Error::PermissionDenied);
        }
        if self.0.is_some() {
            return Err(Error::DuplicateId(doc.id.0));
        }
        doc.validate(Limits::default())?;
        self.0 = Some(doc.clone());
        Ok(())
    }

    fn save(&mut self, expected: RevisionId, doc: &Document, caller: Actor) -> Result<(), Error> {
        let actual = self.current(doc.id, caller)?.revision;
        if expected != actual {
            return Err(Error::Conflict { expected, actual });
        }
        doc.validate(Limits::default())?;
        self.0 = Some(doc.clone());
        Ok(())
    }

    fn open(&self, id: DocumentId, caller: Actor) -> Result<Document, Error> {
        self.current(id, caller).cloned()
    }
}

#[test]
fn h04_paragraph_styles_survive_native_save_and_reopen() {
    let mut writer = engine();
    paragraph(&mut writer, 3, "要点 Summary");
    paragraph(&mut writer, 4, "本文 Body");
    let mut store = SnapshotStore::default();
    store.create(writer.document(), actor()).unwrap();
    let base = writer.document().revision;

    let style = Style {
        parent: Some("Title".into()),
        formatting: Formatting {
            bold: Some(false),
            italic: Some(true),
            size_points: None,
        },
    };
    edit(
        &mut writer,
        Operation::DefineStyle {
            name: "要点".into(),
            style: style.clone(),
        },
    );
    edit(
        &mut writer,
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "要点".into(),
        },
    );
    let saved = writer.document();
    store.save(base, saved, actor()).unwrap();
    let mut reopened = store.reopen(saved.id);
    let doc = reopened.document();
    assert_eq!(doc, saved);
    assert_eq!(doc.styles["要点"], style);
    let summary = doc.block(ObjectId(3)).unwrap();
    assert_eq!(summary.kind, BlockKind::Paragraph("要点 Summary".into()));
    assert_eq!(summary.style, "要点");
    assert_eq!(doc.block(ObjectId(4)).unwrap().style, "Body");
    let expected = Formatting {
        bold: Some(false),
        italic: Some(true),
        size_points: Some(28),
    };
    assert_eq!(doc.effective_style(&summary.style).unwrap(), expected);

    // The reopened paragraph must still inherit size, not a flattened copy.
    let mut parent = doc.styles["Title"].clone();
    parent.formatting.size_points = Some(32);
    edit(
        &mut reopened,
        Operation::DefineStyle {
            name: "Title".into(),
            style: parent,
        },
    );
    let edited = reopened.document();
    let name = &edited.block(ObjectId(3)).unwrap().style;
    assert_eq!(
        edited.effective_style(name).unwrap(),
        Formatting {
            size_points: Some(32),
            ..expected
        }
    );
    assert_eq!(store.open(saved.id, actor()).unwrap(), *saved);
}

#[test]
fn h06_reopened_style_suggestion_stays_pending_until_accepted() {
    let mut writer = engine();
    paragraph(&mut writer, 3, "原稿 Draft");
    let mut store = SnapshotStore::default();
    store.create(writer.document(), actor()).unwrap();
    let base = writer.document().revision;
    let change = ObjectId(4);
    let object = ObjectId(3);
    edit(
        &mut writer,
        Operation::Suggest {
            id: change,
            operations: vec![Operation::ApplyStyle {
                object,
                style: "Caption".into(),
            }],
        },
    );
    let pending = writer.document();
    store.save(base, pending, actor()).unwrap();
    let mut reopened = store.reopen(pending.id);
    let preview = reopened.preview_suggestion(change).unwrap();
    assert_eq!(preview.block(object).unwrap().style, "Caption");
    assert_eq!(reopened.document().block(object).unwrap().style, "Body");
    assert_eq!(
        reopened.document().tracked_changes[0].status,
        ReviewStatus::Pending
    );
    assert_eq!(reopened.history().len(), 1);

    edit(&mut reopened, Operation::Accept { change });
    store
        .save(pending.revision, reopened.document(), actor())
        .unwrap();
    let accepted = store.reopen(pending.id);
    assert_eq!(accepted.document().block(object), preview.block(object));
    assert_eq!(
        accepted.document().tracked_changes[0].status,
        ReviewStatus::Accepted
    );
    assert_eq!(
        accepted.preview_suggestion(change),
        Err(Error::InvalidReview)
    );
}

fn quote_styled_paragraph() -> Document {
    let mut writer = engine();
    paragraph(&mut writer, 3, "引用 Quotation");
    edit(
        &mut writer,
        Operation::ApplyStyle {
            object: ObjectId(3),
            style: "Quote".into(),
        },
    );
    writer.document().clone()
}

#[test]
fn h10_native_reopen_rejects_broken_paragraph_styles() {
    let original = quote_styled_paragraph();
    let mut missing = original.clone();
    missing.styles.remove("Quote");
    assert!(matches!(
        Engine::open(missing, Limits::default()),
        Err(Error::InvalidStyle)
    ));

    let mut orphan = original.clone();
    orphan.styles.get_mut("Quote").unwrap().parent = Some("Missing".into());
    assert!(matches!(
        Engine::open(orphan, Limits::default()),
        Err(Error::InvalidStyle)
    ));

    let mut cycle = original;
    cycle.styles.get_mut("Body").unwrap().parent = Some("Quote".into());
    assert!(matches!(
        Engine::open(cycle, Limits::default()),
        Err(Error::StyleCycle)
    ));
}

#[test]
fn h09_text_export_warns_about_styles_without_turning_paragraphs_into_quotes() {
    let doc = quote_styled_paragraph();
    for format in [Format::Markdown, Format::PlainText] {
        let output = export(format, &doc, Limits::default()).unwrap();
        assert!(output
            .warnings
            .iter()
            .any(|w| w.kind == WarningKind::NativeMetadata));
        let imported = import_text(format, &output.text);
        assert!(imported.warnings.is_empty());
        assert_eq!(kinds(&imported.document), kinds(&doc));
        assert_eq!(imported.document.sections[0].blocks[0].style, "Body");
    }
}
