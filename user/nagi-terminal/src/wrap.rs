//! Splits scrollback lines into screen rows. The screen draws these rows and
//! Terminal scrolls by them, so Page Up and Page Down can reach every part of
//! a line that is taller than the screen (design §4.2, §4.3).

use crate::scrollback::{Line, LineKind};

/// The marker on a line's first row and on the rows it wraps onto. Output rows
/// always start with two spaces, so no shown text can take another marker.
pub(crate) fn markers(kind: LineKind) -> (&'static str, &'static str) {
    match kind {
        // The first row starts with the prompt.
        LineKind::Input => ("", "> "),
        LineKind::Output => ("  ", "  "),
        LineKind::Error => ("! ", "! "),
        LineKind::Notice => ("* ", "* "),
    }
}

/// Cells taken by `ch`: one for ASCII, two otherwise.
pub(crate) fn cells(ch: char) -> usize {
    if ch.is_ascii() {
        1
    } else {
        2
    }
}

/// How many rows `line` takes when `columns` cells fit on a row.
pub(crate) fn row_count(line: &Line, columns: usize) -> usize {
    let mut count = 0;
    walk(line, columns, |_| count += 1);
    count
}

/// Rows `start..end` of `line`, counted from its first row. Every row is at
/// most one screen wide, so a long line costs one pass and no large copy.
pub(crate) fn rows(line: &Line, columns: usize, start: usize, end: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0;
    walk(line, columns, |text| {
        if (start..end).contains(&index) {
            out.push(text.to_owned());
        }
        index += 1;
    });
    out
}

/// Calls `emit` with the text of each row of `line`, in order.
fn walk(line: &Line, columns: usize, mut emit: impl FnMut(&str)) {
    let (marker, continuation) = markers(line.kind);
    let mut row = String::from(marker);
    let mut used = marker.len();
    for ch in line.text.chars() {
        if used + cells(ch) > columns && used > continuation.len() {
            emit(&row);
            row.clear();
            row.push_str(continuation);
            used = continuation.len();
        }
        row.push(ch);
        used += cells(ch);
    }
    emit(&row);
}
