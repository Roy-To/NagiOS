use super::*;

// One actor and one native snapshot, only for exercising the host store seam.
// There is no disk format or durable provider in Writer Core.
#[derive(Default)]
struct SnapshotStore(Option<Document>);

impl SnapshotStore {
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
    let mut reopened =
        Engine::open(store.open(saved.id, actor()).unwrap(), Limits::default()).unwrap();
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
