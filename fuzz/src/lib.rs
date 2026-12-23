//! Exercise finite sets of synthetic format examples through the public parsers,
//! and check that malformed input to selected receivers keeps their guarantees.

pub mod app_manifest;
pub mod nipc_receive;
pub mod notes_markdown;
pub mod search_terms;

#[cfg(test)]
mod mutate;

use nagi_history::activity::{ActorId, ActorKind};
use nagi_sheets_core::{parse_formula, CellError};
use nagi_writer_core::{
    formats::{import, Format, WarningKind},
    Actor, BlockKind, DocumentId, Limits, ObjectId, Provenance,
};

/// Select a small fenced Markdown example with an optional closing fence.
pub fn writer_markdown(choice: u8) {
    let newline = ["\n", "\r\n", "\r"][usize::from(choice % 3)];
    let fence = if choice & 4 == 0 { "```" } else { "~~~" };
    let body = if choice & 8 == 0 { "example" } else { "例文" };
    let closed = choice & 16 == 0;
    let mut text = format!("{fence}text{newline}{body}{newline}");
    if closed {
        text.push_str(fence);
    }

    let mut next_id = 1;
    let result = import(
        Format::Markdown,
        &text,
        DocumentId(ObjectId(1)),
        || {
            next_id += 1;
            Ok(ObjectId(next_id))
        },
        Limits::default(),
        Provenance {
            actor: Actor::new(ActorId(1), ActorKind::User),
            source: "synthetic-format-regression".into(),
            time: 0,
        },
    )
    .expect("the synthetic Markdown import should succeed");
    let block = &result.document.sections[0].blocks[0].kind;
    if closed {
        assert!(result.warnings.is_empty());
        assert!(matches!(block, BlockKind::Code { text, .. } if text == body));
    } else {
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].kind, WarningKind::UnclosedFence);
        assert!(matches!(block, BlockKind::Paragraph(text) if text.contains(body)));
    }
}

/// Select one small arithmetic formula and optionally omit a required delimiter.
pub fn sheets_formula(choice: u8) {
    let left = choice % 9 + 1;
    let right = (choice >> 4) % 9 + 1;
    let operator = ["+", "-", "*", "/"][usize::from((choice >> 2) & 3)];
    let (formula, valid) = match choice & 3 {
        0 => (format!("=({left}{operator}{right})"), true),
        1 => (format!("={left} {operator} {right}"), true),
        2 => (format!("({left}{operator}{right})"), false),
        _ => (format!("=({left}{operator}{right}"), false),
    };
    let parsed = parse_formula(&formula);
    if valid {
        assert!(parsed.is_ok());
    } else {
        assert!(matches!(parsed, Err(CellError::InvalidSyntax)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_examples_have_the_expected_import_outcome() {
        for choice in 0..=u8::MAX {
            writer_markdown(choice);
        }
    }

    #[test]
    fn sheets_examples_have_the_expected_parse_outcome() {
        for choice in 0..=u8::MAX {
            sheets_formula(choice);
        }
    }
}
