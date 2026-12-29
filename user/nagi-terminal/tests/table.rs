use nagi_terminal::commands::{lookup, CommandId, Lookup, Risk, COMMANDS};
use nagi_terminal::parse::{parse_line, ParseError, MAX_INPUT_BYTES, MAX_WORDS};
use nagi_terminal::scrollback::{sanitize, LineKind, Scrollback, MAX_BYTES, MAX_LINES};

fn words(line: &str) -> Vec<String> {
    parse_line(line).expect("parses")
}

#[test]
fn parse_splits_words_and_keeps_quoted_text_literal() {
    assert_eq!(words("  echo  a\tb  "), ["echo", "a", "b"]);
    assert_eq!(words("echo \"a b\" 'c d'"), ["echo", "a b", "c d"]);
    assert_eq!(words("echo '$HOME | x'"), ["echo", "$HOME | x"]);
    assert_eq!(words("echo *.txt"), ["echo", "*.txt"]);
    assert!(words("   ").is_empty());
}

#[test]
fn parse_rejects_pipes_redirection_variables_and_bad_input() {
    for (line, op) in [
        ("ls | cat", '|'),
        ("echo a > f", '>'),
        ("cat < f", '<'),
        ("echo a; rm f", ';'),
        ("echo a & ", '&'),
        ("echo `x`", '`'),
        ("echo $HOME", '$'),
        ("rm a\\ b", '\\'),
    ] {
        assert_eq!(
            parse_line(line),
            Err(ParseError::UnsupportedOperator(op)),
            "{line}"
        );
    }
    assert_eq!(parse_line("echo \"a"), Err(ParseError::UnclosedQuote));
    assert_eq!(
        parse_line("echo \u{1b}[2J"),
        Err(ParseError::ControlCharacter)
    );
    for hidden in [
        "\u{200b}",
        "\u{202e}",
        "\u{feff}",
        "\u{2028}",
        "\u{fe0f}",
        "\u{e0041}",
        "あ",
    ] {
        assert_eq!(
            parse_line(&format!("touch a{hidden}b")),
            Err(ParseError::UnsupportedCharacter),
            "{hidden:?}"
        );
    }
    assert_eq!(
        parse_line(&"a".repeat(MAX_INPUT_BYTES + 1)),
        Err(ParseError::TooLong)
    );
    assert_eq!(
        parse_line(&"a ".repeat(MAX_WORDS + 1)),
        Err(ParseError::TooManyWords)
    );
}

#[test]
fn parse_accepts_input_exactly_at_the_limits() {
    let most_words = vec!["a"; MAX_WORDS].join(" ");
    assert_eq!(parse_line(&most_words).map(|w| w.len()), Ok(MAX_WORDS));
    let longest = "a".repeat(MAX_INPUT_BYTES);
    assert_eq!(parse_line(&longest).map(|w| w.len()), Ok(1));
}

#[test]
fn lookup_finds_only_commands_in_the_table() {
    let id = |line: &str| match lookup(&words(line)) {
        Lookup::Found { spec, .. } => Some(spec.id),
        Lookup::Unknown => None,
    };
    assert_eq!(id("echo hi"), Some(CommandId::Echo));
    assert_eq!(id("nagi version"), Some(CommandId::NagiVersion));
    assert_eq!(
        id("nagi permission list"),
        Some(CommandId::NagiPermissionList)
    );
    for unknown in [
        "/bin/ls",
        "./ls",
        "bash",
        "sudo ls",
        "nagi",
        "nagi ps",
        "nagi permission",
        "LS",
        "sh -c ls",
    ] {
        assert_eq!(id(unknown), None, "{unknown} must not run");
    }
    match lookup(&words("nagi session --json")) {
        Lookup::Found { args, .. } => assert_eq!(args, ["--json"]),
        Lookup::Unknown => panic!("nagi session is in the table"),
    }
}

#[test]
fn command_table_marks_deletion_and_overwrite_as_confirmed() {
    let risk = |id| COMMANDS.iter().find(|spec| spec.id == id).unwrap().risk;
    assert_eq!(risk(CommandId::Rm), Risk::ConfirmAlways);
    assert_eq!(risk(CommandId::Cp), Risk::ConfirmOnOverwrite);
    assert_eq!(risk(CommandId::Mv), Risk::ConfirmOnOverwrite);
    assert_eq!(risk(CommandId::Cat), Risk::None);
    assert_eq!(COMMANDS.len(), 17);
}

#[test]
fn sanitize_shows_control_characters_as_visible_symbols() {
    assert_eq!(sanitize("a\u{1b}[2Jb"), "a\u{241b}[2Jb");
    assert_eq!(sanitize("x\ry"), "x\u{240d}y");
    assert_eq!(sanitize("\u{7f}\u{9b}"), "\u{2421}\u{fffd}");
    assert_eq!(sanitize("a\u{202e}b\u{2066}"), "a\u{fffd}b\u{fffd}");
    assert_eq!(sanitize("日本語\ttab"), "日本語 tab");
    assert_eq!(
        sanitize("a\u{200b}\u{2028}\u{061c}\u{feff}\u{34f}\u{fe0f}\u{e0041}\u{3164}b"),
        "a\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}\u{fffd}b"
    );
}

#[test]
fn scrollback_keeps_at_most_2000_lines_dropping_the_oldest() {
    let mut scrollback = Scrollback::new();
    for n in 0..MAX_LINES + 5 {
        scrollback.push(LineKind::Output, &n.to_string());
    }
    assert_eq!(scrollback.len(), MAX_LINES);
    assert_eq!(scrollback.lines().next().unwrap().text, "5");
    scrollback.push(LineKind::Error, "a\nb");
    assert_eq!(scrollback.lines().last().unwrap().text, "b");
    assert_eq!(scrollback.lines().last().unwrap().kind, LineKind::Error);
}

#[test]
fn scrollback_keeps_at_most_one_mebibyte() {
    let mut scrollback = Scrollback::new();
    let line = "あ".repeat(1000);
    for _ in 0..400 {
        scrollback.push(LineKind::Output, &line);
    }
    assert!(scrollback.byte_len() <= MAX_BYTES);
    assert!(scrollback.len() < 400);
    scrollback.push(LineKind::Output, &"x".repeat(MAX_BYTES + 10));
    assert_eq!(scrollback.len(), 1);
    assert!(scrollback.byte_len() <= MAX_BYTES);
    scrollback.push(LineKind::Output, &"あ".repeat(MAX_BYTES / 3 + 10));
    assert_eq!(scrollback.len(), 1);
    let kept = &scrollback.lines().next().unwrap().text;
    assert!(kept.len() <= MAX_BYTES && kept.len() > MAX_BYTES - 3);
    assert!(kept.chars().all(|ch| ch == 'あ'));
    let control_count = MAX_BYTES / 3 + 1;
    scrollback.push(LineKind::Output, &"\r".repeat(control_count));
    let kept = &scrollback.lines().last().unwrap().text;
    assert_eq!(kept.len(), (MAX_BYTES / 3) * 3);
    assert!(kept.chars().all(|ch| ch == '\u{240d}'));
}

#[test]
fn one_huge_push_keeps_only_the_newest_lines() {
    let mut scrollback = Scrollback::new();
    let text = (0..MAX_LINES * 3)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    scrollback.push(LineKind::Output, &text);
    assert_eq!(scrollback.len(), MAX_LINES);
    assert_eq!(
        scrollback.lines().next().unwrap().text,
        (MAX_LINES * 2).to_string()
    );
    assert_eq!(
        scrollback.lines().last().unwrap().text,
        (MAX_LINES * 3 - 1).to_string()
    );
}

#[test]
fn scrollback_view_scrolls_and_returns_to_bottom_on_new_output() {
    let mut scrollback = Scrollback::new();
    for n in 0..10 {
        scrollback.push(LineKind::Output, &n.to_string());
    }
    let texts = |s: &Scrollback| {
        s.visible(3)
            .iter()
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(texts(&scrollback), ["7", "8", "9"]);
    scrollback.scroll_up(5, 3);
    assert_eq!(texts(&scrollback), ["2", "3", "4"]);
    scrollback.scroll_up(usize::MAX, 3);
    assert_eq!(texts(&scrollback), ["0", "1", "2"]);
    scrollback.scroll_down(1);
    assert_eq!(texts(&scrollback), ["1", "2", "3"]);
    scrollback.push(LineKind::Output, "10");
    assert_eq!(texts(&scrollback), ["8", "9", "10"]);
}
