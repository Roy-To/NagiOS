//! A `|` inside a table cell is text: it survives saving and Markdown export.

use nagi_notes::{
    export_markdown, import_markdown, Block, BlockKind, HostObjectIdSource, NoteDocument, ObjectId,
    Timestamp,
};

fn table(rows: &[&[&str]]) -> BlockKind {
    let row = |cells: &&[&str]| cells.iter().map(|cell| cell.to_string()).collect();
    BlockKind::Table {
        rows: rows.iter().map(row).collect(),
    }
}

fn note(kind: BlockKind) -> NoteDocument {
    let mut note = NoteDocument::new(ObjectId(1), "Title", Timestamp(1));
    note.blocks.push(Block::new(ObjectId(2), kind));
    note
}

/// The table that a Markdown note with these lines holds.
fn imported(lines: &[&str]) -> BlockKind {
    let markdown = format!("# Title\n\n{}\n", lines.join("\n"));
    let ids = HostObjectIdSource::default();
    let mut note = import_markdown(ObjectId(1), &markdown, &ids, Timestamp(1));
    assert_eq!(note.blocks.len(), 1, "{lines:?}");
    note.blocks.remove(0).kind
}

/// The cells of a second row that is written like this.
fn cells(line: &str) -> Vec<String> {
    match imported(&["| A |", "| --- |", line]) {
        BlockKind::Table { mut rows } => rows.remove(1),
        other => panic!("not a table: {other:?}"),
    }
}

/// Cells with `|` and `\` in every place that could be taken for the end of a
/// cell or for the mark before a `|`.
const TRICKY: [&str; 14] = [
    "|", "||", "a|b", "|a", "a|", "\\", "\\\\", "a\\", "\\a", "\\|", "\\\\|", "|\\", "a\\|b",
    "\\|\\|",
];

/// The storage owner is reached over a Unix socket.
#[cfg(unix)]
#[test]
fn tables_with_bars_in_their_cells_are_saved_as_they_are() {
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
    for cell in TRICKY {
        // First, in the middle and last, in the header and below it.
        for rows in [
            [[cell, "b", "c"], ["d", "e", "f"]],
            [["a", cell, "c"], ["d", "e", cell]],
            [["a", "b", cell], [cell, cell, cell]],
            [["a", "b", "c"], ["", cell, ""]],
        ] {
            let note = note(table(&[&rows[0], &rows[1]]));
            let candidate = NoteDocument { revision, ..note };
            let saved = channel.commit(&candidate, revision);
            let saved = saved.unwrap_or_else(|error| panic!("{rows:?}: {error:?}"));
            revision += 1;
            assert_eq!(saved.blocks, candidate.blocks);
            let read = channel.load(ObjectId(1)).unwrap().unwrap();
            assert_eq!((read.revision, &read.blocks), (revision, &candidate.blocks));
        }
    }
    drop(channel);
    owner.join().unwrap();
}

#[test]
fn exported_tables_read_back_and_are_written_as_before() {
    for cell in TRICKY {
        let kind = table(&[&[cell, "b"], &["c", cell]]);
        let exported = export_markdown(&note(kind.clone()));
        let lines: Vec<_> = exported.lines().skip(2).collect();
        assert_eq!(imported(&lines), kind, "{lines:?}");
    }
    let kind = table(&[&["a|b", "\\"], &["\\|", "a\\\\|"]]);
    assert_eq!(
        export_markdown(&note(kind))
            .lines()
            .skip(2)
            .collect::<Vec<_>>(),
        [r"| a\|b | \ |", "| --- | --- |", r"| \\| | a\\\| |"]
    );
}

#[test]
fn only_a_bar_after_a_backslash_is_text() {
    for (line, expected) in [
        (r"| a\|b |", &["a|b"][..]),
        (r"| a\\|b |", &[r"a\|b"]),
        (r"| a \| b | c |", &["a | b", "c"]),
        (r"| a\ | b |", &[r"a\", "b"]),
        (r"|a\nb|c|", &[r"a\nb", "c"]),
        // Without the closing bar, also where the last one is text.
        (r"| a | b", &["a", "b"]),
        (r"| a | b\|", &["a", "b|"]),
        (r"| a | b\||", &["a", "b|"]),
        // Rows without such a bar read as before.
        ("| a | b |", &["a", "b"]),
        ("|a||b|", &["a", "", "b"]),
        ("||a||", &["a"]),
        ("| | a | |", &["", "a", ""]),
        ("  | a |  ", &["a"]),
        ("|", &[""]),
        ("|||", &[""]),
        ("| 表 | 日本語 |", &["表", "日本語"]),
    ] {
        assert_eq!(cells(line), expected, "{line}");
    }
}
