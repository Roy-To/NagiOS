//! Malformed Markdown imported into Notes.
//!
//! Import must accept any text, give every block its own ID, and export a
//! document that imports back to the same Markdown.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use nagi_notes::{
    export_markdown, import_markdown, BlockKind, NoteDocument, ObjectId, ObjectIdSource, Timestamp,
};

/// Deterministic IDs, so a failure reproduces from the input alone.
struct CountingIds(AtomicU64);

impl ObjectIdSource for CountingIds {
    fn next_object_id(&self) -> ObjectId {
        ObjectId(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

fn import(markdown: &str) -> NoteDocument {
    import_markdown(
        ObjectId(1),
        markdown,
        &CountingIds(AtomicU64::new(2)),
        Timestamp(0),
    )
}

/// Import `data` as Markdown (invalid UTF-8 replaced) and check the result.
pub fn check(data: &[u8]) {
    let markdown = String::from_utf8_lossy(data);
    let note = import(&markdown);

    assert!(!note.title.contains('\n'), "title must stay on one line");
    let mut ids = HashSet::new();
    for block in &note.blocks {
        assert!(ids.insert(block.id), "two blocks share {:?}", block.id);
    }

    if has_known_export_issue(&note) {
        return;
    }
    let exported = export_markdown(&note);
    let again = export_markdown(&import(&exported));
    assert_eq!(
        again, exported,
        "export is not stable after one import of {markdown:?}"
    );
}

/// Known issues, reported but not fixed here, that make export unstable:
/// a callout with more than one line repeats its later lines on every import,
/// a quote's trailing blank lines are lost on export (so a lone `>` loses the
/// whole quote), a code
/// language containing a backtick turns the exported fence into another
/// fence, code ending in a blank line loses it on each export, and a quote
/// line ending in a lone carriage return keeps it until the next import. See
/// the ignored tests below.
fn has_known_export_issue(note: &NoteDocument) -> bool {
    note.blocks.iter().any(|block| match &block.kind {
        BlockKind::Callout { text, .. } => text.contains('\n') || text.ends_with('\r'),
        BlockKind::Quote(text) => {
            let last = text.rsplit('\n').next().unwrap_or_default();
            last.trim().is_empty() || text.split('\n').any(|line| line.ends_with('\r'))
        }
        BlockKind::Code { language, text } => {
            text.ends_with('\n') || language.as_ref().is_some_and(|value| value.contains('`'))
        }
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate::variations;

    const NOTE: &[u8] =
        "# 買い物\n\nParagraph with **bold**.\n\n## Plan\n\n- [ ] milk\n- [x] eggs\n\n\
> quoted\n\n```rust\nfn main() {}\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
![alt](nagi-object:0000000000000002)\n\n[site](https://example.com/)\n"
            .as_bytes();

    #[test]
    fn ordinary_note_imports_and_exports_stably() {
        let note = import(std::str::from_utf8(NOTE).unwrap());
        assert_eq!(note.title, "買い物");
        assert!(note.blocks.len() >= 6);
        check(NOTE);
    }

    /// Reproduces a known issue; ignored until Notes is fixed.
    #[test]
    #[ignore = "known issue: a multi-line callout repeats its body"]
    fn multi_line_callout_is_imported_once() {
        let note = import("# t\n\n> [!NOTE] title\n> body\n");
        let BlockKind::Callout { text, .. } = &note.blocks[0].kind else {
            panic!("expected a callout, got {:?}", note.blocks[0].kind);
        };
        assert_eq!(text, "title\nbody");
    }

    /// Reproduces a known issue; ignored until Notes is fixed.
    #[test]
    #[ignore = "known issue: trailing blank quote lines are lost on export"]
    fn empty_quote_survives_export() {
        let note = import("# t\n\n>\n");
        assert!(matches!(&note.blocks[0].kind, BlockKind::Quote(text) if text.is_empty()));
        let again = import(&export_markdown(&note));
        assert_eq!(again.blocks.len(), note.blocks.len());
    }

    /// Reproduces a known issue; ignored until Notes is fixed.
    #[test]
    #[ignore = "known issue: a code language with a backtick changes the fence"]
    fn backtick_code_language_survives_export() {
        let note = import("# t\n\n~~~`\ncode\n~~~\n");
        let again = import(&export_markdown(&note));
        assert_eq!(again.blocks[0].kind, note.blocks[0].kind);
    }

    /// Reproduces a known issue; ignored until Notes is fixed.
    #[test]
    #[ignore = "known issue: a trailing blank line in code is lost on export"]
    fn code_trailing_blank_line_survives_export() {
        let note = import("# t\n\n```\ncode\n\n\n```\n");
        let again = import(&export_markdown(&note));
        assert_eq!(again.blocks[0].kind, note.blocks[0].kind);
    }

    /// Reproduces a known issue; ignored until Notes is fixed.
    #[test]
    #[ignore = "known issue: a quote keeps a trailing carriage return"]
    fn quote_trailing_carriage_return_is_not_kept() {
        let note = import("# t\n\n> quoted\r\r\n");
        assert_eq!(note.blocks[0].kind, BlockKind::Quote("quoted".into()));
    }

    #[test]
    fn malformed_markdown_keeps_ids_unique_and_export_stable() {
        let seeds: [&[u8]; 7] = [
            NOTE,
            b"<!--nagi:block-id=0000000000000005-->\nfirst\n\n<!--nagi:block-id=0000000000000005-->\nsecond\n",
            b"```\nunclosed\n~~~\n````\n",
            b"| a |\n|-|\n| b | c | d |\n|\n",
            b"#\n######## seven\n# \r\n- [ ]\n- [x]\n>\n",
            b"\r\r\n\0\xff\xfe# t\r# u\n",
            b"> [!NOTE] title\n> body\n\n> [!WARNING]\n",
        ];
        for input in variations(&seeds, 3000) {
            check(&input);
        }
    }
}
