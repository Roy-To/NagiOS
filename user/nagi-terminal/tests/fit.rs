//! M07.03 and M07.05 for Terminal: on every width and height, in English and
//! Japanese, long lines are wrapped without losing a character, no cell is
//! drawn past the last whole column or row, and the cursor stays on screen.

use nagi_localization::Locale;
use nagi_terminal::screen::{RowKind, Screen, BACKGROUND, CELL_HEIGHT, CELL_WIDTH};
use nagi_terminal::scrollback::LineKind;
use nagi_terminal::Terminal;

const MARGIN: usize = 4;
const LONG_NAME: &str = "quarterly-planning-review-with-the-design-and-engineering-teams";
const LONG_JAPANESE: &str = "来年度の予算と採用計画についての部門横断の打ち合わせメモ";

/// Output, an error and a notice, with long English and Japanese text.
fn filled(locale: Locale) -> Terminal {
    let mut terminal = Terminal::new(locale);
    terminal.submit(&format!("echo {LONG_NAME} {LONG_JAPANESE}"));
    terminal.submit(&format!("{LONG_NAME}x"));
    terminal.submit("echo 日本語とEnglishが混ざった行です mixed");
    terminal.submit("help");
    terminal
}

/// Cells taken by `text`: one for ASCII, two otherwise.
fn cells(text: &str) -> usize {
    text.chars()
        .map(|ch| if ch.is_ascii() { 1 } else { 2 })
        .sum()
}

fn marker(kind: LineKind, first: bool) -> &'static str {
    match (kind, first) {
        (LineKind::Input, true) => "",
        (LineKind::Input, false) => "> ",
        (LineKind::Output, _) => "  ",
        (LineKind::Error, _) => "! ",
        (LineKind::Notice, _) => "* ",
    }
}

fn row_kind(kind: LineKind) -> RowKind {
    match kind {
        LineKind::Input => RowKind::Input,
        LineKind::Output => RowKind::Output,
        LineKind::Error => RowKind::Error,
        LineKind::Notice => RowKind::Notice,
    }
}

/// The rows above the prompt read back as the end of the scrollback: every
/// row starts with the marker of its kind and the characters after the
/// markers are the last characters of the lines, in order. Wherever a marker
/// and one wide character fit on a row, no character is lost.
#[test]
fn every_character_of_a_long_line_is_on_a_row_at_every_width() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut terminal = filled(locale);
        let lines: Vec<_> = terminal
            .scrollback()
            .lines()
            .map(|line| (line.kind, line.text.clone()))
            .collect();
        let all: String = lines.iter().map(|(_, text)| text.as_str()).collect();
        for (width, height) in (15..=1024u16)
            .map(|width| (width, 768))
            .chain((15..=640).map(|width| (width, 200)))
        {
            let screen = Screen::new(width, height);
            screen.fit(&mut terminal);
            let columns = screen.columns();
            let rows = screen.layout(&terminal);
            let context = format!("{locale:?} {width}x{height} ({columns} columns)");
            let mut read = String::new();
            for row in &rows[..rows.len() - 1] {
                assert!(
                    cells(&row.text) <= columns,
                    "row wider than the screen: {context}"
                );
                let rest = match row.kind {
                    RowKind::Input => row.text.strip_prefix(marker(LineKind::Input, false)),
                    RowKind::Prompt => panic!("a second prompt: {context}"),
                    kind => {
                        let line = [LineKind::Output, LineKind::Error, LineKind::Notice]
                            .into_iter()
                            .find(|&line| row_kind(line) == kind)
                            .unwrap();
                        let mark = marker(line, true);
                        Some(
                            row.text
                                .strip_prefix(&mark[..mark.len().min(columns)])
                                .unwrap_or_else(|| {
                                    panic!("{:?} lost its marker: {context}", row.text)
                                }),
                        )
                    }
                };
                read.push_str(rest.unwrap_or(&row.text));
            }
            if columns >= 4 {
                assert!(!read.is_empty(), "{context}");
                assert!(all.ends_with(&read), "characters lost: {context}\n{read}");
                // Where every row fits, all of the scrollback is there.
                if rows.len() < screen.rows() {
                    assert_eq!(read, all, "{context}");
                }
            }
        }
    }
}

/// Nothing is drawn past the last whole column or below the last whole row,
/// so no cell is cut at the edge, and the cursor is on the screen.
#[test]
fn no_cell_is_cut_at_the_edge_and_the_cursor_stays_on_screen() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut terminal = filled(locale);
        for ch in LONG_NAME.chars() {
            terminal.handle_key(nagi_terminal::Key::Char(ch));
        }
        let sizes = (15..=640u16)
            .flat_map(|width| [(width, 200), (width, 60)])
            .chain((32..=200u16).flat_map(|height| [(320, height), (100, height)]));
        for (width, height) in sizes {
            let screen = Screen::new(width, height);
            screen.fit(&mut terminal);
            let context = format!("{locale:?} {width}x{height}");
            let (columns, rows) = (screen.columns(), screen.rows());
            let layout = screen.layout(&terminal);
            assert!(layout.len() <= rows, "{context}");
            let prompt = layout.last().unwrap();
            assert_eq!(prompt.kind, RowKind::Prompt, "{context}");
            let cursor = prompt.cursor.unwrap();
            assert!(
                cursor < columns,
                "the cursor is past the last column: {context}"
            );
            let pixels = screen.render(&terminal);
            let (width, height) = (usize::from(screen.width()), usize::from(screen.height()));
            let right = MARGIN + columns * CELL_WIDTH;
            let bottom = MARGIN + rows * CELL_HEIGHT;
            for (index, pixel) in pixels.chunks_exact(4).enumerate() {
                let (x, y) = (index % width, index / width);
                if x >= right || y >= bottom || x < MARGIN || y < MARGIN {
                    assert_eq!(pixel, BACKGROUND, "drawn at ({x}, {y}): {context}");
                }
            }
            assert_eq!(pixels.len(), width * height * 4, "{context}");
        }
    }
}
