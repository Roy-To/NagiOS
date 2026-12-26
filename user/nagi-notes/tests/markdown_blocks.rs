//! Callouts, quotes and code keep their lines through import, export and saving.

use nagi_notes::{
    export_markdown, import_markdown, Block, BlockKind, HostObjectIdSource, NoteDocument, ObjectId,
    Timestamp,
};

fn callout(text: &str) -> BlockKind {
    BlockKind::Callout {
        kind: "NOTE".to_owned(),
        text: text.to_owned(),
    }
}

fn quote(text: &str) -> BlockKind {
    BlockKind::Quote(text.to_owned())
}

fn code(text: &str) -> BlockKind {
    BlockKind::Code {
        language: Some("rust".to_owned()),
        text: text.to_owned(),
    }
}

fn paragraph(text: &str) -> BlockKind {
    BlockKind::Paragraph(text.to_owned())
}

fn note(kinds: &[BlockKind]) -> NoteDocument {
    let mut note = NoteDocument::new(ObjectId(1), "Title", Timestamp(1));
    for (kind, id) in kinds.iter().zip(2..) {
        note.blocks.push(Block::new(ObjectId(id), kind.clone()));
    }
    note
}

fn import(body: &str) -> Vec<BlockKind> {
    let ids = HostObjectIdSource::default();
    let markdown = format!("# Title\n\n{body}");
    let note = import_markdown(ObjectId(1), &markdown, &ids, Timestamp(1));
    note.blocks.into_iter().map(|block| block.kind).collect()
}

fn export(kinds: &[BlockKind]) -> String {
    let exported = export_markdown(&note(kinds));
    exported.strip_prefix("# Title\n\n").unwrap().to_owned()
}

/// Texts with blank lines in every place, and with text that looks like the
/// Markdown around it.
const TEXTS: [&str; 15] = [
    "",
    "one",
    "one\ntwo",
    "one\ntwo\nthree",
    "one\n",
    "one\n\n",
    "one\n\ntwo",
    "one\n\ntwo\n",
    "\n",
    "\n\n",
    "\none",
    "> one\n> two",
    "one\n[!TIP] two",
    "# one\n- [ ] two",
    "注記\n本文\n",
];

#[test]
fn a_callout_is_read_once() {
    for (body, text) in [
        ("> [!NOTE] title\n", "title"),
        ("> [!NOTE] title\n> body\n", "title\nbody"),
        (
            "> [!NOTE] title\n> body\n>\n> more\n",
            "title\nbody\n\nmore",
        ),
        ("> [!NOTE] title\n>\n", "title\n"),
        ("> [!NOTE]\n> body\n", "\nbody"),
        ("> [!NOTE]\n", ""),
        (">[!NOTE] title\n>body\n", "title\nbody"),
    ] {
        assert_eq!(import(body), [callout(text)], "{body:?}");
    }
    // The kind closes on the first line.
    assert_eq!(import("> [!NOTE\n> ] body\n"), [quote("[!NOTE\n] body")]);
}

#[test]
fn exported_blocks_read_back_and_stay_the_same() {
    for text in TEXTS {
        for kind in [callout(text), quote(text), code(text)] {
            // Alone, and with a neighbour that could be taken into the block.
            for kinds in [
                vec![kind.clone()],
                vec![paragraph("before"), kind.clone(), paragraph("after")],
            ] {
                let exported = export(&kinds);
                assert_eq!(import(&exported), kinds, "{exported:?}");
                assert_eq!(export(&import(&exported)), exported);
            }
        }
    }
}

#[test]
fn carriage_returns_at_the_end_of_a_line_are_not_text() {
    for end in ["\r\n", "\r\r\n"] {
        for (body, kind) in [
            ("> one\n> two\n", quote("one\ntwo")),
            ("> [!NOTE] one\n> two\n", callout("one\ntwo")),
            ("```rust\none\ntwo\n```\n", code("one\ntwo")),
        ] {
            assert_eq!(import(&body.replace('\n', end)), [kind], "{end:?}");
        }
    }
}

/// These are also the bytes of notes that are saved already, so they must not
/// change.
#[test]
fn blocks_without_blank_lines_at_the_end_are_written_as_before() {
    for (kind, expected) in [
        (quote("one"), "> one\n"),
        (quote("one\n\ntwo"), "> one\n> \n> two\n"),
        (callout(""), "> [!NOTE] \n"),
        (callout("one"), "> [!NOTE] one\n"),
        (callout("one\ntwo"), "> [!NOTE] one\n> two\n"),
        (code(""), "```rust\n\n```\n"),
        (code("one\n\ntwo"), "```rust\none\n\ntwo\n```\n"),
        (code("```"), "````rust\n```\n````\n"),
    ] {
        assert_eq!(export(&[kind]), expected);
    }
}

/// The storage owner is reached over a Unix socket.
#[cfg(unix)]
#[test]
fn blocks_are_saved_as_they_are() {
    use nagi_notes::owner_channel::{dispatch, read_request, write_reply, OwnerChannelNoteStore};
    use nagi_notes::{InMemoryNoteStore, NoteStore};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::thread;

    let store = Arc::new(InMemoryNoteStore::new());
    let (client, mut peer) = UnixStream::pair().unwrap();
    let owned = store.clone();
    let owner = thread::spawn(move || {
        while let Ok(request) = read_request(&mut peer) {
            write_reply(&mut peer, &dispatch(&*owned, request)).unwrap();
        }
    });
    let channel = OwnerChannelNoteStore::new(client).unwrap();
    let mut revision = 0;
    for text in TEXTS {
        for kind in [callout(text), quote(text), code(text)] {
            let candidate = NoteDocument {
                revision,
                ..note(&[paragraph("before"), kind.clone(), paragraph("after")])
            };
            let saved = channel.commit(&candidate, revision);
            let saved = saved.unwrap_or_else(|error| panic!("{kind:?}: {error:?}"));
            revision += 1;
            assert_eq!(saved.blocks, candidate.blocks);
            let read = channel.load(ObjectId(1)).unwrap().unwrap();
            assert_eq!((read.revision, &read.blocks), (revision, &candidate.blocks));
        }
    }
    drop(channel);
    owner.join().unwrap();
}
