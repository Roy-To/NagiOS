use nagi_localization::Locale;
use nagi_terminal::commands::COMMANDS;
use nagi_terminal::input::{History, InputLine, MAX_HISTORY};
use nagi_terminal::parse::MAX_INPUT_BYTES;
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

#[test]
fn input_line_accepts_ascii_only_and_edits_at_the_cursor() {
    let mut input = InputLine::new();
    for ch in "ecoh".chars() {
        assert!(input.insert(ch));
    }
    assert!(
        !input.insert('あ'),
        "Japanese input waits for the shared IME path"
    );
    assert!(!input.insert('\u{1b}'));
    input.left();
    input.backspace();
    input.right();
    assert!(input.insert('o'));
    assert_eq!(input.text(), "echo");
    input.left();
    input.backspace();
    assert_eq!((input.text(), input.cursor()), ("eco", 2));
    assert_eq!(input.take(), "eco");
    assert_eq!(input.text(), "");
    input.set("x".repeat(MAX_INPUT_BYTES).as_str());
    assert!(!input.insert('y'));
}

#[test]
fn history_navigates_in_memory_and_is_bounded() {
    let mut history = History::new();
    history.record("echo a");
    history.record("echo a");
    history.record("");
    history.record("pwd");
    assert_eq!(history.entries().count(), 2);
    assert_eq!(history.older("draft"), Some("pwd".to_owned()));
    assert_eq!(history.older("pwd"), Some("echo a".to_owned()));
    assert_eq!(history.older("echo a"), None);
    assert_eq!(history.newer(), Some("pwd".to_owned()));
    assert_eq!(history.newer(), Some("draft".to_owned()));
    assert_eq!(history.newer(), None);
    for n in 0..MAX_HISTORY + 3 {
        history.record(&format!("echo {n}"));
    }
    assert_eq!(history.entries().count(), MAX_HISTORY);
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
        .any(|l| l.text.starts_with("nagi permission list")));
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
fn japanese_locale_localizes_messages_but_not_command_names() {
    let mut terminal = Terminal::new(Locale::JaJp);
    type_line(&mut terminal, "foo");
    assert_eq!(
        last(&terminal),
        (LineKind::Error, "不明なコマンドです: foo".to_owned())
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
fn catalogs_have_the_same_keys() {
    let keys = |text: &str| {
        let mut keys: Vec<String> = text
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, _)| k.to_owned())
            .collect();
        keys.sort();
        keys
    };
    let en = keys(include_str!("../locales/en-US.lang"));
    let ja = keys(include_str!("../locales/ja-JP.lang"));
    assert_eq!(en, ja);
    let mut unique = en.clone();
    unique.dedup();
    assert_eq!(unique, en);
    for spec in COMMANDS {
        assert!(
            en.iter().any(|k| k == spec.summary_key),
            "{}",
            spec.summary_key
        );
    }
}
