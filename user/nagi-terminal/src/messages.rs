//! Terminal's user-facing text in `en-US` and `ja-JP`, with English fallback.
//! Command names and machine-readable identifiers are not localized.

use nagi_localization::Locale;

const EN_US: &str = include_str!("../locales/en-US.lang");
const JA_JP: &str = include_str!("../locales/ja-JP.lang");
const MISSING_TEXT: &str = "Text unavailable.";

/// Every fixed key the code uses, besides the command table's summary keys.
pub const KEYS: &[&str] = &[
    "terminal.title",
    "terminal.help.header",
    "terminal.history.empty",
    "terminal.notice.interrupted",
    "terminal.error.unknown_command",
    "terminal.error.input_too_long",
    "terminal.error.too_many_words",
    "terminal.error.unclosed_quote",
    "terminal.error.control_character",
    "terminal.error.unsupported_character",
    "terminal.error.unsupported_operator",
    "terminal.error.unexpected_arguments",
    "terminal.error.not_available",
    "terminal.workspace.not_found",
    "terminal.workspace.not_a_directory",
    "terminal.workspace.is_a_directory",
    "terminal.workspace.already_exists",
    "terminal.workspace.too_large",
    "terminal.workspace.link",
    "terminal.workspace.path_too_long",
    "terminal.workspace.failed",
    "terminal.workspace.copy_incomplete",
    "terminal.workspace.same_path",
    "terminal.workspace.not_a_file",
    "terminal.workspace.same_file",
    "terminal.workspace.wrong_operands",
    "terminal.workspace.cat_truncated",
    "terminal.workspace.ls_truncated",
    "terminal.confirm.delete",
    "terminal.confirm.delete_many",
    "terminal.confirm.replace",
    "terminal.confirm.cancelled",
    "terminal.storage.missing",
    "terminal.storage.not_a_directory",
    "terminal.storage.link",
    "terminal.storage.unreadable",
];

pub fn text(locale: Locale, key: &str) -> &'static str {
    let selected = match locale {
        Locale::EnUs => EN_US,
        Locale::JaJp => JA_JP,
    };
    lookup_with_fallback(selected, EN_US, key)
}

fn lookup_with_fallback(selected: &'static str, english: &'static str, key: &str) -> &'static str {
    lookup(selected, key)
        .or_else(|| lookup(english, key))
        .unwrap_or(MISSING_TEXT)
}

/// The text for `key` with `{0}` replaced by `value`.
pub fn format(locale: Locale, key: &str, value: &str) -> String {
    text(locale, key).replacen("{0}", value, 1)
}

fn lookup(catalog: &'static str, key: &str) -> Option<&'static str> {
    catalog
        .lines()
        .find_map(|line| {
            line.split_once('=')
                .filter(|(k, _)| *k == key)
                .map(|(_, v)| v)
        })
        .filter(|value| !value.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::{lookup_with_fallback, MISSING_TEXT};

    #[test]
    fn blank_selected_entry_falls_back_without_trimming_nonblank_text() {
        let english = "terminal.title=Terminal\n";
        for selected in ["terminal.title=\n", "terminal.title= \t\r\n"] {
            assert_eq!(
                lookup_with_fallback(selected, english, "terminal.title"),
                "Terminal"
            );
            assert_eq!(
                lookup_with_fallback(selected, selected, "terminal.title"),
                MISSING_TEXT
            );
        }
        let localized = "terminal.title= 端末 \n";
        assert_eq!(
            lookup_with_fallback(localized, english, "terminal.title"),
            " 端末 "
        );
    }
}
