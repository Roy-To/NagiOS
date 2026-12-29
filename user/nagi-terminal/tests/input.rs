use nagi_terminal::input::{History, InputLine, MAX_HISTORY};
use nagi_terminal::parse::MAX_INPUT_BYTES;
use nagi_terminal::scrollback::{LineKind, Scrollback};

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

#[test]
fn history_and_input_refuse_text_the_keyboard_could_not_type() {
    let mut history = History::new();
    history.record(&"a".repeat(MAX_INPUT_BYTES + 1));
    history.record("echo \u{1b}");
    history.record("echo あ");
    assert_eq!(history.entries().count(), 0);
    let mut input = InputLine::new();
    assert!(!input.set("echo \u{1b}[2J"));
    assert!(!input.set("echo あ"));
    assert!(!input.set(&"a".repeat(MAX_INPUT_BYTES + 1)));
    assert_eq!(input.text(), "");
    assert!(input.set("echo ok"));
    assert_eq!((input.text(), input.cursor()), ("echo ok", 7));
}

#[test]
fn submitting_drops_the_unsent_draft() {
    let mut history = History::new();
    history.record("echo a");
    assert_eq!(history.older("secret draft"), Some("echo a".to_owned()));
    history.record("echo a");
    assert_eq!(history.newer(), None);
    assert_eq!(history.older(""), Some("echo a".to_owned()));
    assert_eq!(history.newer(), Some(String::new()));
}

#[test]
fn history_restores_only_drafts_the_keyboard_can_produce() {
    let mut history = History::new();
    history.record("pwd");
    let valid = "x".repeat(MAX_INPUT_BYTES);
    let oversized = "x".repeat(MAX_INPUT_BYTES + 1);
    for (draft, expected) in [
        (&valid[..], &valid[..]),
        (&oversized[..], ""),
        ("日本語", ""),
    ] {
        assert_eq!(history.older(draft).as_deref(), Some("pwd"));
        assert_eq!(history.newer().as_deref(), Some(expected));
    }
}

#[test]
fn debug_output_hides_typed_text() {
    let mut history = History::new();
    history.record("echo secret-token");
    let mut input = InputLine::new();
    for ch in "secret-draft".chars() {
        input.insert(ch);
    }
    let mut scrollback = Scrollback::new();
    scrollback.push(LineKind::Output, "secret-output");
    let shown = format!("{history:?} {input:?} {scrollback:?}");
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn editing_stops_at_the_ends() {
    let mut input = InputLine::new();
    input.backspace();
    input.left();
    input.right();
    assert!(input.insert('a'));
    input.right();
    input.left();
    input.left();
    input.backspace();
    assert_eq!((input.text(), input.cursor()), ("a", 0));
    let mut history = History::new();
    assert_eq!(history.newer(), None);
    assert_eq!(history.older("x"), None);
}
