//! Terminal's user-facing text in `en-US` and `ja-JP`, with English fallback.
//! Command names and machine-readable identifiers are not localized.

use nagi_localization::Locale;

const EN_US: &str = include_str!("../locales/en-US.lang");
const JA_JP: &str = include_str!("../locales/ja-JP.lang");
const MISSING_TEXT: &str = "Text unavailable.";

pub fn text(locale: Locale, key: &str) -> &'static str {
    let selected = match locale {
        Locale::EnUs => EN_US,
        Locale::JaJp => JA_JP,
    };
    lookup(selected, key)
        .or_else(|| lookup(EN_US, key))
        .unwrap_or(MISSING_TEXT)
}

/// The text for `key` with `{0}` replaced by `value`.
pub fn format(locale: Locale, key: &str, value: &str) -> String {
    text(locale, key).replacen("{0}", value, 1)
}

fn lookup(catalog: &'static str, key: &str) -> Option<&'static str> {
    catalog.lines().find_map(|line| {
        line.split_once('=')
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v)
    })
}
