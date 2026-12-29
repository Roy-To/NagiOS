use nagi_localization::Locale;
use nagi_terminal::scrollback::LineKind;
use nagi_terminal::{Key, Outcome, State, Terminal};

#[test]
fn page_keys_scroll_by_the_screen_height() {
    let mut terminal = Terminal::new(Locale::EnUs);
    terminal.set_view_rows(2);
    for n in 0..4 {
        terminal.submit(&format!("echo {n}"));
    }
    let top = |t: &Terminal| t.scrollback().visible(2)[0].text.clone();
    assert_eq!(top(&terminal), "nsh> echo 3");
    terminal.handle_key(Key::PageUp);
    assert_eq!(top(&terminal), "nsh> echo 2");
    terminal.handle_key(Key::PageDown);
    assert_eq!(top(&terminal), "nsh> echo 3");
}

fn type_line(terminal: &mut Terminal, line: &str) -> Option<Outcome> {
    for ch in line.chars() {
        terminal.handle_key(Key::Char(ch));
    }
    terminal.handle_key(Key::Enter)
}

fn last(terminal: &Terminal) -> (LineKind, String) {
    let line = terminal.scrollback().lines().last().expect("a line");
    (line.kind, line.text.clone())
}

#[test]
fn terminal_runs_basic_builtins() {
    let mut terminal = Terminal::new(Locale::EnUs);
    assert_eq!(
        type_line(&mut terminal, "echo hello 'big world'"),
        Some(Outcome::Succeeded)
    );
    let lines: Vec<_> = terminal
        .scrollback()
        .lines()
        .map(|l| (l.kind, l.text.clone()))
        .collect();
    assert_eq!(
        lines,
        [
            (LineKind::Input, "nsh> echo hello 'big world'".to_owned()),
            (LineKind::Output, "hello big world".to_owned())
        ]
    );
    assert_eq!(
        type_line(&mut terminal, "history"),
        Some(Outcome::Succeeded)
    );
    assert_eq!(
        last(&terminal),
        (LineKind::Output, "    2  history".to_owned())
    );
    assert_eq!(type_line(&mut terminal, "help"), Some(Outcome::Succeeded));
    assert!(terminal
        .scrollback()
        .lines()
        .any(|l| l.text.starts_with("exit")));
    terminal.handle_key(Key::CtrlL);
    assert_eq!(terminal.scrollback().len(), 0);
    assert_eq!(type_line(&mut terminal, "exit now"), Some(Outcome::Failed));
    assert_eq!(terminal.state(), State::Ready);
    assert_eq!(type_line(&mut terminal, "exit"), Some(Outcome::Exited));
    assert_eq!(terminal.state(), State::Exited { code: 0 });
    assert_eq!(
        type_line(&mut terminal, "echo late"),
        None,
        "no input after exit"
    );
}

#[test]
fn unknown_and_unavailable_commands_never_report_success() {
    let mut terminal = Terminal::new(Locale::EnUs);
    assert_eq!(type_line(&mut terminal, "/bin/sh"), Some(Outcome::Unknown));
    assert_eq!(
        last(&terminal),
        (LineKind::Error, "unknown command: /bin/sh".to_owned())
    );
    assert_eq!(
        type_line(&mut terminal, "nagi version"),
        Some(Outcome::Failed)
    );
    assert_eq!(last(&terminal).0, LineKind::Error);
    assert_eq!(type_line(&mut terminal, "ls | cat"), Some(Outcome::Failed));
    assert_eq!(type_line(&mut terminal, ""), None);
}

#[test]
fn ctrl_c_discards_the_line_and_history_keys_recall_it() {
    let mut terminal = Terminal::new(Locale::EnUs);
    type_line(&mut terminal, "echo one");
    for ch in "echo two".chars() {
        terminal.handle_key(Key::Char(ch));
    }
    assert_eq!(terminal.handle_key(Key::CtrlC), Some(Outcome::Interrupted));
    assert_eq!(terminal.input().text(), "");
    assert_eq!(
        last(&terminal),
        (LineKind::Notice, "Interrupted.".to_owned())
    );
    terminal.handle_key(Key::Up);
    assert_eq!(terminal.input().text(), "echo one");
    terminal.handle_key(Key::Down);
    assert_eq!(terminal.input().text(), "");
}

#[test]
fn history_return_restores_the_draft_cursor_for_the_next_edit() {
    let mut terminal = Terminal::new(Locale::EnUs);
    type_line(&mut terminal, "echo first");
    type_line(&mut terminal, "echo second");

    for ch in "echo ac".chars() {
        terminal.handle_key(Key::Char(ch));
    }
    terminal.handle_key(Key::Left);
    assert_eq!(terminal.input().cursor(), 6);

    terminal.handle_key(Key::Up);
    assert_eq!(terminal.input().text(), "echo second");
    assert_eq!(terminal.input().cursor(), "echo second".len());
    terminal.handle_key(Key::Up);
    terminal.handle_key(Key::Down);
    terminal.handle_key(Key::Down);

    assert_eq!(terminal.input().text(), "echo ac");
    assert_eq!(terminal.input().cursor(), 6);
    terminal.handle_key(Key::Char('b'));
    assert_eq!(terminal.input().text(), "echo abc");
}

#[test]
fn japanese_locale_localizes_messages_but_not_command_names() {
    let mut terminal = Terminal::new(Locale::JaJp);
    type_line(&mut terminal, "foo");
    assert_eq!(
        last(&terminal),
        (LineKind::Error, "知らないコマンドです: foo".to_owned())
    );
    type_line(&mut terminal, "help");
    assert!(terminal
        .scrollback()
        .lines()
        .any(|l| l.text.starts_with("echo") && l.text.contains("表示する")));
    assert_eq!(
        nagi_terminal::messages::text(Locale::JaJp, "terminal.title"),
        "Terminal"
    );
}
#[test]
fn submit_refuses_text_the_keyboard_path_would_refuse() {
    let mut terminal = Terminal::new(Locale::EnUs);
    assert_eq!(terminal.submit("echo あ"), Some(Outcome::Failed));
    assert_eq!(last(&terminal).0, LineKind::Error);
    assert_eq!(terminal.submit("echo \u{1b}[2J"), Some(Outcome::Failed));
    assert_eq!(
        terminal.submit(&"a".repeat(2 * 1024 * 1024)),
        Some(Outcome::Failed)
    );
    terminal.handle_key(Key::Up);
    assert_eq!(
        terminal.input().text(),
        "",
        "refused lines are not kept in history"
    );
}

#[test]
fn ctrl_c_on_an_empty_line_does_nothing() {
    let mut terminal = Terminal::new(Locale::EnUs);
    assert_eq!(terminal.handle_key(Key::CtrlC), None);
    assert_eq!(terminal.scrollback().len(), 0);
}

#[test]
fn help_lists_only_commands_that_run_in_this_version() {
    let mut terminal = Terminal::new(Locale::EnUs);
    terminal.submit("help");
    let names: Vec<String> = terminal
        .scrollback()
        .lines()
        .filter(|l| l.kind == LineKind::Output)
        .skip(1)
        .map(|l| l.text.split_whitespace().next().unwrap().to_owned())
        .collect();
    assert_eq!(names, ["help", "echo", "clear", "history", "exit"]);
}

#[test]
fn editing_keys_stop_at_the_ends() {
    let mut terminal = Terminal::new(Locale::EnUs);
    terminal.set_view_rows(0);
    for key in [
        Key::Backspace,
        Key::Left,
        Key::Right,
        Key::Down,
        Key::PageUp,
        Key::PageDown,
    ] {
        assert_eq!(terminal.handle_key(key), None);
    }
    terminal.handle_key(Key::Char('a'));
    terminal.handle_key(Key::Right);
    terminal.handle_key(Key::Left);
    terminal.handle_key(Key::Left);
    terminal.handle_key(Key::Backspace);
    assert_eq!(
        (terminal.input().text(), terminal.input().cursor()),
        ("a", 0)
    );
}

#[test]
fn every_key_the_runner_uses_is_listed() {
    let source = include_str!("../src/terminal.rs");
    let used: Vec<&str> = source
        .split('"')
        .filter(|part| part.starts_with("terminal.") && !part.contains(' '))
        .collect();
    assert!(used.len() > 5);
    for key in used {
        assert!(nagi_terminal::messages::KEYS.contains(&key), "{key}");
    }
}
