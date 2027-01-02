use std::collections::BTreeMap;

const EN_US: &str = include_str!("../locales/en-US.properties");
const JA_JP: &str = include_str!("../locales/ja-JP.properties");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Locale {
    EnUs,
    JaJp,
}

impl Locale {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "en-US" | "en-us" | "en" => Some(Self::EnUs),
            "ja-JP" | "ja-jp" | "ja" => Some(Self::JaJp),
            _ => None,
        }
    }

    pub const fn tag(self) -> &'static str {
        match self {
            Self::EnUs => "en-US",
            Self::JaJp => "ja-JP",
        }
    }
}

pub struct Localizer {
    locale: Locale,
    en_us: BTreeMap<&'static str, &'static str>,
    ja_jp: BTreeMap<&'static str, &'static str>,
}

impl Localizer {
    pub fn new(locale: Locale) -> Self {
        Self::from_catalogs(locale, EN_US, JA_JP)
    }

    fn from_catalogs(locale: Locale, en_us: &'static str, ja_jp: &'static str) -> Self {
        Self {
            locale,
            en_us: parse_catalog(en_us),
            ja_jp: parse_catalog(ja_jp),
        }
    }

    pub fn locale(&self) -> Locale {
        self.locale
    }

    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// Resolve selected locale first, then en-US. Unknown keys resolve to a
    /// localized generic message rather than leaking an internal key to UI.
    pub fn text(&self, key: &str) -> &str {
        let selected = match self.locale {
            Locale::EnUs => self.en_us.get(key),
            Locale::JaJp => self.ja_jp.get(key),
        };
        selected
            .copied()
            .or_else(|| self.en_us.get(key).copied())
            .unwrap_or(match self.locale {
                Locale::EnUs => "Text unavailable",
                Locale::JaJp => "表示できません",
            })
    }

    pub fn required_keys() -> &'static [&'static str] {
        &[
            "app.title",
            "app.host_preview",
            "prompt.command",
            "prompt.document",
            "empty.notes",
            "empty.note",
            "state.dirty",
            "state.saved",
            "state.saving",
            "state.save_failed",
            "action.help",
            "action.quick_title",
            "message.created",
            "message.opened",
            "message.saved",
            "message.deleted",
            "message.restored",
            "message.closed",
            "message.language",
            "message.host_preview",
            "message.search_empty",
            "message.search_results",
            "error.not_found",
            "error.no_open_note",
            "error.invalid_id",
            "error.unsaved_close",
            "error.invalid_command",
            "error.preview_storage",
            "error.title_required",
            "product.pointer_prev",
            "product.pointer_next",
            "product.pointer_new",
            "product.pointer_title",
            "product.pointer_body",
            "product.pointer_delete",
            "product.pointer_trash",
            "product.pointer_close",
            "product.pointer_save",
            "product.pointer_cancel",
            "product.pointer_back",
            "product.pointer_restore",
            "product.pointer_confirm",
            "product.pointer_discard",
            "product.pointer_keep",
            "product.pointer_paragraph",
            "product.surface_title",
            "product.storage_notice",
            "product.storage_detail",
            "product.empty_notice",
            "product.empty_detail",
            "product.empty_hint",
            "product.new_note_hint",
            "product.scroll_hint",
            "product.new_note_position",
            "product.unreadable_notice",
            "product.read_only_notice",
            "product.read_only_detail",
            "product.note_position",
            "product.untitled",
            "product.editing_notice",
            "product.editing_detail",
            "product.editing_body_notice",
            "product.selection_hint",
            "product.editing_hint",
            "product.save_rejected",
            "product.save_unconfirmed_reopen",
            "product.save_unsupported",
            "product.input_full",
            "product.save_hint",
            "product.editing_save_hint",
            "product.next_paragraph_hint",
            "product.cancel_hint",
            "product.discard_confirm",
            "product.close_hint",
            "product.delete_hint",
            "product.delete_confirm",
            "product.delete_rejected",
            "product.trash_hint",
            "product.trash_notice",
            "product.trash_empty_notice",
            "product.trash_back_hint",
            "product.restore_hint",
            "product.restore_rejected",
            "product.previous_revision",
            "product.restore_previous_confirm",
            "product.revision_unavailable",
            "product.restore_activity_unconfirmed",
            "product.pointer_previous_revision",
            "product.title_field",
            "product.body_field",
        ]
    }

    pub fn catalog_complete(locale: Locale) -> bool {
        let source = match locale {
            Locale::EnUs => EN_US,
            Locale::JaJp => JA_JP,
        };
        let catalog = parse_catalog(source);
        Self::required_keys()
            .iter()
            .all(|key| catalog.contains_key(key))
    }
}

fn parse_catalog(input: &'static str) -> BTreeMap<&'static str, &'static str> {
    input
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            line.split_once('=')
                .map(|(key, value)| (key.trim(), value.trim()))
                // A blank value counts as missing, so lookup falls back to en-US.
                .filter(|(_, value)| !value.is_empty())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_blank_translation_falls_back_to_english() {
        let localizer =
            Localizer::from_catalogs(Locale::JaJp, "a=Alpha\nb=Beta\nc=Gamma", "a=アルファ\nb= ");
        assert_eq!(localizer.text("a"), "アルファ");
        assert_eq!(localizer.text("b"), "Beta");
        assert_eq!(localizer.text("c"), "Gamma");
        assert_eq!(localizer.text("d"), "表示できません");
    }

    #[test]
    fn both_catalogs_define_the_same_keys_and_require_every_product_key() {
        let english = parse_catalog(EN_US);
        let japanese = parse_catalog(JA_JP);
        assert!(english.keys().eq(japanese.keys()));
        for key in english.keys().filter(|key| key.starts_with("product.")) {
            assert!(Localizer::required_keys().contains(key), "{key}");
        }
    }

    #[test]
    fn japanese_trash_confirmation_describes_moving_to_trash() {
        assert_eq!(
            parse_catalog(JA_JP)["product.pointer_confirm"],
            "ゴミ箱へ移動"
        );
    }

    /// The Desktop names the app on its tile, before Notes is opened.
    #[test]
    fn japanese_uses_the_name_that_the_desktop_shows() {
        let desktop = parse_catalog(include_str!("../../nagi-localization/locales/ja-JP.lang"));
        let name = desktop["desktop.notes.title"];
        let japanese = parse_catalog(JA_JP);
        for key in ["product.surface_title", "product.note_position"] {
            assert!(japanese[key].ends_with(name), "{key}: {}", japanese[key]);
        }
        for (key, value) in japanese {
            assert!(!value.contains("ノート"), "{key}: {value}");
        }
    }
}
