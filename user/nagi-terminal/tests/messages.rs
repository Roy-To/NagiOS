use nagi_localization::Locale;
use nagi_terminal::commands::COMMANDS;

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

#[test]
fn every_message_key_used_by_the_code_exists_in_both_languages() {
    for key in nagi_terminal::messages::KEYS {
        for locale in [Locale::EnUs, Locale::JaJp] {
            assert_ne!(
                nagi_terminal::messages::text(locale, key),
                "Text unavailable.",
                "{key}"
            );
        }
    }
}

#[test]
fn format_fills_the_value_in_the_selected_language() {
    use nagi_terminal::messages::{format, text};
    assert_eq!(
        format(Locale::JaJp, "terminal.error.unknown_command", "foo"),
        "知らないコマンドです: foo"
    );
    assert_eq!(text(Locale::JaJp, "terminal.title"), "Terminal");
    assert_eq!(text(Locale::EnUs, "no.such.key"), "Text unavailable.");
}
