use nagi_localization::Locale;
use nagi_terminal::keys::KeyMapper;
use nagi_terminal::screen::{RowKind, Screen, BACKGROUND, CELL_HEIGHT, CELL_WIDTH, ERROR};
use nagi_terminal::{Key, Terminal};

const LEFT_SHIFT: u16 = 42;
const LEFT_CTRL: u16 = 29;

fn press(mapper: &mut KeyMapper, code: u16) -> Option<Key> {
    let key = mapper.handle(code, true);
    assert_eq!(
        mapper.handle(code, false),
        None,
        "a release never makes a key"
    );
    key
}

#[test]
fn us_keys_map_to_printable_ascii_with_shift() {
    let mut keys = KeyMapper::new();
    let typed: String = [30, 57, 2, 11, 12, 52, 53, 40, 39, 43]
        .into_iter()
        .filter_map(|code| match press(&mut keys, code) {
            Some(Key::Char(ch)) => Some(ch),
            _ => None,
        })
        .collect();
    assert_eq!(typed, "a 10-./';\\");
    keys.handle(LEFT_SHIFT, true);
    let shifted: String = [30, 2, 40, 39, 53, 12, 43]
        .into_iter()
        .filter_map(|code| match press(&mut keys, code) {
            Some(Key::Char(ch)) => Some(ch),
            _ => None,
        })
        .collect();
    assert_eq!(shifted, "A!\":?_|");
    keys.handle(LEFT_SHIFT, false);
    assert_eq!(press(&mut keys, 30), Some(Key::Char('a')));
}

#[test]
fn editing_and_control_keys_map_to_terminal_keys() {
    let mut keys = KeyMapper::new();
    for (code, key) in [
        (28, Key::Enter),
        (96, Key::Enter),
        (14, Key::Backspace),
        (103, Key::Up),
        (108, Key::Down),
        (105, Key::Left),
        (106, Key::Right),
        (104, Key::PageUp),
        (109, Key::PageDown),
    ] {
        assert_eq!(press(&mut keys, code), Some(key), "{code}");
    }
    keys.handle(LEFT_CTRL, true);
    assert_eq!(press(&mut keys, 46), Some(Key::CtrlC));
    assert_eq!(press(&mut keys, 38), Some(Key::CtrlL));
    assert_eq!(press(&mut keys, 30), None, "other Ctrl letters do nothing");
    keys.handle(LEFT_CTRL, false);
    assert_eq!(press(&mut keys, 46), Some(Key::Char('c')));
    assert_eq!(press(&mut keys, 1), None, "Escape is not used");
    assert_eq!(press(&mut keys, 59), None, "F1 is not used");
}

#[test]
fn layout_marks_kinds_so_output_cannot_look_like_errors_or_input() {
    let mut terminal = Terminal::new(Locale::EnUs);
    terminal.submit("echo '! fake error'");
    terminal.submit("nope");
    let screen = Screen::new(400, 200);
    let rows = screen.layout(&terminal);
    let texts: Vec<(RowKind, String)> = rows.iter().map(|r| (r.kind, r.text.clone())).collect();
    let n = texts.len();
    assert_eq!(texts[n - 1], (RowKind::Prompt, "nsh> ".to_owned()));
    assert_eq!(
        texts[n - 2],
        (RowKind::Error, "! unknown command: nope".to_owned())
    );
    assert_eq!(texts[n - 4], (RowKind::Output, "  ! fake error".to_owned()));
    assert_eq!(texts[n - 5].0, RowKind::Input);
}

#[test]
fn layout_wraps_long_lines_and_keeps_the_newest_rows() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let screen = Screen::new((CELL_WIDTH * 20 + 8) as u16, (CELL_HEIGHT * 4 + 8) as u16);
    assert_eq!((screen.columns(), screen.rows()), (20, 4));
    screen.fit(&mut terminal);
    terminal.submit(&format!("echo {}", "x".repeat(40)));
    let rows = screen.layout(&terminal);
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|row| screen.width_of(&row.text) <= 20));
    assert_eq!(rows[0].text, format!("  {}", "x".repeat(18)));
    assert_eq!(rows[2].text, "  xxxx");
    assert_eq!(rows[3].kind, RowKind::Prompt);
}

#[test]
fn wide_text_takes_two_cells() {
    let screen = Screen::new(400, 200);
    assert_eq!(screen.width_of("ab"), 2);
    assert_eq!(screen.width_of("日本"), 4);
}

#[test]
fn prompt_row_scrolls_to_keep_the_cursor_visible() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let screen = Screen::new((CELL_WIDTH * 10 + 8) as u16, (CELL_HEIGHT * 3 + 8) as u16);
    for ch in "abcdefghij".chars() {
        terminal.handle_key(Key::Char(ch));
    }
    let rows = screen.layout(&terminal);
    let prompt = rows.last().unwrap();
    assert_eq!(
        (prompt.text.as_str(), prompt.cursor),
        ("bcdefghij", Some(9))
    );
    terminal.handle_key(Key::Left);
    let prompt = screen.layout(&terminal).pop().unwrap();
    assert_eq!(
        (prompt.text.as_str(), prompt.cursor),
        ("abcdefghij", Some(9))
    );
    for _ in 0..20 {
        terminal.handle_key(Key::Left);
    }
    let prompt = screen.layout(&terminal).pop().unwrap();
    assert_eq!(
        (prompt.text.as_str(), prompt.cursor),
        ("nsh> abcde", Some(5))
    );
}

#[test]
fn render_fills_the_frame_and_draws_errors_in_their_color() {
    let mut terminal = Terminal::new(Locale::EnUs);
    terminal.submit("nope");
    let screen = Screen::new(320, 120);
    let pixels = screen.render(&terminal);
    assert_eq!(pixels.len(), 320 * 120 * 4);
    assert_eq!(&pixels[..4], &BACKGROUND);
    assert!(pixels.chunks(4).any(|px| px == ERROR));
    assert!(pixels.chunks(4).filter(|px| *px != BACKGROUND).count() > 50);
}

#[test]
fn wrapped_japanese_command_errors_keep_their_text_and_error_pixels() {
    let screen = Screen::new((CELL_WIDTH * 12 + 8) as u16, (CELL_HEIGHT * 8 + 8) as u16);
    let mut terminal = Terminal::new(Locale::JaJp);
    screen.fit(&mut terminal);
    terminal.submit("foo");
    let rows = screen.layout(&terminal);
    let errors: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.kind == RowKind::Error)
        .collect();
    assert!(errors.len() > 1);
    let text: String = errors
        .iter()
        .map(|(_, row)| {
            assert!(screen.width_of(&row.text) <= screen.columns());
            row.text.strip_prefix("! ").unwrap()
        })
        .collect();
    assert_eq!(text, "知らないコマンドです: foo");
    assert_eq!(rows.last().unwrap().text, "nsh> ");

    let pixels = screen.render(&terminal);
    let stride = usize::from(screen.width()) * 4;
    for (index, row) in rows.iter().enumerate() {
        let start = (4 + index * CELL_HEIGHT) * stride;
        let end = start + CELL_HEIGHT * stride;
        let draws_error = pixels[start..end]
            .chunks_exact(4)
            .any(|pixel| pixel == ERROR);
        assert_eq!(draws_error, row.kind == RowKind::Error);
    }
}

#[test]
fn narrow_terminal_preserves_error_markers_without_drawing_partial_cells() {
    for locale in [Locale::EnUs, Locale::JaJp] {
        let mut terminal = Terminal::new(locale);
        terminal.submit("foo");
        let error = terminal
            .scrollback()
            .lines()
            .find(|line| line.kind == nagi_terminal::scrollback::LineKind::Error)
            .unwrap()
            .text
            .clone();

        for columns in 1..=4 {
            let screen = Screen::new((CELL_WIDTH * columns + 8) as u16, 200);
            screen.fit(&mut terminal);
            let rows = screen.layout(&terminal);
            assert!(rows.iter().all(|row| screen.width_of(&row.text) <= columns));
            assert!(rows
                .iter()
                .filter(|row| row.kind == RowKind::Error)
                .all(|row| row.text.starts_with('!')));
            assert!(rows.iter().any(|row| row.kind == RowKind::Error));

            let rgba = screen.render(&terminal);
            let stride = usize::from(screen.width()) * 4;
            for scanline in rgba.chunks_exact(stride) {
                assert!(scanline[stride - 16..]
                    .chunks_exact(4)
                    .all(|pixel| pixel == BACKGROUND));
            }
        }

        let wide = Screen::new(320, 200);
        wide.fit(&mut terminal);
        let visible: String = wide
            .layout(&terminal)
            .iter()
            .filter(|row| row.kind == RowKind::Error)
            .map(|row| row.text.strip_prefix("! ").unwrap())
            .collect();
        assert_eq!(visible, error);
    }
}

#[test]
fn screen_size_is_clamped_to_the_surface_contract() {
    let screen = Screen::new(5000, 5000);
    assert_eq!((screen.width(), screen.height()), (1024, 768));
    let tiny = Screen::new(1, 1);
    assert!(tiny.columns() >= 1 && tiny.rows() >= 2);
}

#[test]
fn page_up_reaches_the_start_of_a_line_taller_than_the_screen() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let screen = Screen::new((CELL_WIDTH * 20 + 8) as u16, (CELL_HEIGHT * 4 + 8) as u16);
    screen.fit(&mut terminal);
    terminal.submit(&format!("echo a{}z", "b".repeat(198)));
    let bottom = screen.layout(&terminal);
    assert_eq!(bottom.len(), 4);
    assert!(bottom[2].text.ends_with('z'), "{:?}", bottom[2].text);
    let mut seen_output_start = false;
    let mut reached_top = false;
    for _ in 0..40 {
        terminal.handle_key(Key::PageUp);
        let rows = screen.layout(&terminal);
        assert_eq!(rows.len(), 4);
        assert!(rows.iter().all(|row| screen.width_of(&row.text) <= 20));
        seen_output_start |= rows
            .iter()
            .any(|row| row.text == format!("  a{}", "b".repeat(17)));
        if rows[0].text.starts_with("nsh> echo ab") {
            reached_top = true;
            break;
        }
    }
    assert!(seen_output_start, "the first row of the output is shown");
    assert!(reached_top, "Page Up reaches the typed command");
    let top = screen.layout(&terminal);
    terminal.handle_key(Key::PageUp);
    assert_eq!(screen.layout(&terminal), top, "Page Up stops at the top");
    terminal.handle_key(Key::PageDown);
    assert_ne!(screen.layout(&terminal), top, "Page Down moves at once");
    for _ in 0..40 {
        terminal.handle_key(Key::PageDown);
    }
    assert_eq!(screen.layout(&terminal), bottom);
}

#[test]
fn a_taller_narrower_view_keeps_a_scroll_offset_that_still_fits() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let initial = Screen::new((CELL_WIDTH * 40 + 8) as u16, (CELL_HEIGHT * 4 + 8) as u16);
    initial.fit(&mut terminal);
    terminal.submit(&format!("echo {}z", "x".repeat(159)));
    terminal.handle_key(Key::PageUp);
    assert_eq!(terminal.scrollback().offset(), 3);

    let resized = Screen::new((CELL_WIDTH * 12 + 8) as u16, (CELL_HEIGHT * 14 + 8) as u16);
    resized.fit(&mut terminal);

    assert_eq!(terminal.scrollback().offset(), 3);
    let scrolled = resized.layout(&terminal);
    terminal.handle_key(Key::PageDown);
    assert_ne!(scrolled, resized.layout(&terminal));

    terminal.handle_key(Key::PageUp);
    Screen::new(400, 400).fit(&mut terminal);
    assert_eq!(terminal.scrollback().offset(), 0);
}

#[test]
fn wrapped_input_rows_do_not_look_like_output() {
    let mut terminal = Terminal::new(Locale::EnUs);
    let screen = Screen::new((CELL_WIDTH * 20 + 8) as u16, (CELL_HEIGHT * 10 + 8) as u16);
    screen.fit(&mut terminal);
    terminal.submit(&format!("echo {}", "y".repeat(30)));
    let rows = screen.layout(&terminal);
    let input: Vec<&str> = rows
        .iter()
        .filter(|row| row.kind == RowKind::Input)
        .map(|row| row.text.as_str())
        .collect();
    assert_eq!(input.len(), 3);
    assert!(input[0].starts_with("nsh> echo"));
    assert!(
        input[1..].iter().all(|row| row.starts_with("> ")),
        "{input:?}"
    );
    assert!(rows
        .iter()
        .filter(|row| row.kind == RowKind::Output)
        .all(|row| row.text.starts_with("  ")));
}

#[test]
fn key_mapper_reset_releases_held_modifiers() {
    let mut keys = KeyMapper::new();
    keys.handle(LEFT_SHIFT, true);
    keys.handle(LEFT_CTRL, true);
    keys.reset();
    assert_eq!(press(&mut keys, 30), Some(Key::Char('a')));
}

#[test]
fn a_wrapped_japanese_interrupt_uses_notice_markers_and_does_not_leave_draft_text() {
    use nagi_terminal::screen::NOTICE;

    let mut terminal = Terminal::new(Locale::JaJp);
    let screen = Screen::new((CELL_WIDTH * 7 + 8) as u16, 200);
    screen.fit(&mut terminal);
    for value in "draft".chars() {
        terminal.handle_key(Key::Char(value));
    }
    terminal.handle_key(Key::CtrlC);
    let rows = screen.layout(&terminal);
    let notices: Vec<&str> = rows
        .iter()
        .filter(|row| row.kind == RowKind::Notice)
        .map(|row| {
            assert!(screen.width_of(&row.text) <= screen.columns());
            row.text
                .strip_prefix("* ")
                .expect("notice prefix on each row")
        })
        .collect();
    assert!(notices.len() > 1);
    assert_eq!(
        notices.concat(),
        nagi_terminal::messages::text(Locale::JaJp, "terminal.notice.interrupted")
    );
    assert_eq!(rows.last().unwrap().text, "nsh> ");

    let stride = usize::from(screen.width()) * 4;
    let pixels = screen.render(&terminal);
    for (index, row) in rows.iter().enumerate() {
        let start = (4 + index * CELL_HEIGHT) * stride;
        let end = start + CELL_HEIGHT * stride;
        assert_eq!(
            pixels[start..end]
                .chunks_exact(4)
                .any(|pixel| pixel == NOTICE),
            row.kind == RowKind::Notice
        );
    }
}
