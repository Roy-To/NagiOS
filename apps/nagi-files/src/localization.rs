use crate::{EntryKind, FilesError, FilesErrorKind, InspectorTab};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Locale {
    EnUs,
    JaJp,
}

impl Locale {
    pub fn parse(tag: &str) -> Self {
        match tag.to_ascii_lowercase().as_str() {
            "ja-jp" | "ja" => Self::JaJp,
            _ => Self::EnUs,
        }
    }
}

pub fn text(locale: Locale, key: &str) -> Option<&'static str> {
    let selected = match locale {
        Locale::EnUs => EN_US,
        Locale::JaJp => JA_JP,
    };
    resolve(selected, EN_US, key)
}

pub(crate) fn inspector_tab_text(locale: Locale, tab: InspectorTab) -> &'static str {
    let key = match tab {
        InspectorTab::Preview => "files.inspector.preview",
        InspectorTab::Metadata => "files.inspector.metadata",
        InspectorTab::Activity => "files.inspector.activity",
        InspectorTab::Versions => "files.inspector.versions",
        InspectorTab::Provenance => "files.inspector.provenance",
    };
    text(locale, key).unwrap_or(key)
}

pub(crate) fn entry_kind_text(locale: Locale, kind: EntryKind) -> &'static str {
    let key = match kind {
        EntryKind::Folder => "files.kind.folder",
        EntryKind::File => "files.kind.file",
        EntryKind::Symlink => "files.kind.symlink",
        EntryKind::Unsupported => "files.kind.unsupported",
    };
    text(locale, key).unwrap_or(key)
}

/// A missing or blank translation uses the English text, never blank text.
fn resolve(selected: &'static str, english: &'static str, key: &str) -> Option<&'static str> {
    lookup(selected, key).or_else(|| lookup(english, key))
}

/// Returns the localized user-facing message used by Files surfaces for an
/// operation error.
pub fn error_message(locale: Locale, error: &FilesError) -> String {
    let key = match error.kind {
        FilesErrorKind::PermissionDenied | FilesErrorKind::PermissionRequired => {
            "files.error.permission"
        }
        FilesErrorKind::ProviderUnavailable | FilesErrorKind::CapabilityUnavailable => {
            "files.error.unavailable"
        }
        FilesErrorKind::Conflict | FilesErrorKind::AlreadyExists => "files.error.conflict",
        FilesErrorKind::SandboxEscape => "files.error.sandbox_escape",
        FilesErrorKind::SymlinkNotAllowed => "files.error.symlink",
        FilesErrorKind::NotFound => "files.error.not_found",
        FilesErrorKind::IsDirectory => "files.error.is_directory",
        FilesErrorKind::UnsupportedEntry => "files.error.unsupported_entry",
        FilesErrorKind::Cancelled => "files.error.cancelled",
        FilesErrorKind::ConfirmationRequired => "files.error.confirmation_required",
        FilesErrorKind::InvalidConfirmation => "files.error.invalid_confirmation",
        FilesErrorKind::ActivityUnavailable | FilesErrorKind::ActivityFailure => {
            "files.error.activity_unavailable"
        }
        FilesErrorKind::ProviderFailure | FilesErrorKind::StorageFull => {
            "files.error.operation_failed"
        }
        FilesErrorKind::CorruptMetadata => "files.error.corrupt_metadata",
        FilesErrorKind::ReadOnly => "files.error.read_only",
        FilesErrorKind::WorkspaceUnavailable => "files.error.workspace_unavailable",
        FilesErrorKind::DestinationInsideSource => "files.error.destination_inside_source",
        FilesErrorKind::InvalidName => "files.error.invalid_name",
        FilesErrorKind::NotDirectory => "files.error.not_directory",
        FilesErrorKind::FileTooLarge => "files.error.preview_too_large",
        FilesErrorKind::InvalidLocation => "files.error.invalid_location",
        FilesErrorKind::PartialFailure => "files.error.partial_failure",
    };
    text(locale, key)
        .unwrap_or("The operation failed.")
        .to_owned()
}

pub fn keys(resource: &str) -> Vec<&str> {
    resource
        .lines()
        .filter_map(|line| line.split_once('=').map(|(key, _)| key.trim()))
        .filter(|key| !key.is_empty() && !key.starts_with('#'))
        .collect()
}

pub const EN_US: &str = include_str!("../locales/en-US.properties");
pub const JA_JP: &str = include_str!("../locales/ja-JP.properties");

fn lookup(resource: &'static str, wanted: &str) -> Option<&'static str> {
    resource.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        (key.trim() == wanted && !value.is_empty()).then_some(value)
    })
}

#[cfg(test)]
mod tests {
    use super::{error_message, lookup, resolve, Locale, EN_US, JA_JP};
    use crate::{FilesError, FilesErrorKind};

    #[test]
    fn files_pointer_labels_fall_back_to_the_english_catalog() {
        let partial_japanese = "files.pointer.open=開く\nfiles.pointer.copy=  \n";
        assert_eq!(
            resolve(partial_japanese, EN_US, "files.pointer.open"),
            Some("開く")
        );
        assert_eq!(
            resolve(partial_japanese, EN_US, "files.pointer.copy"),
            Some("Copy")
        );
        assert_eq!(
            resolve(partial_japanese, EN_US, "files.pointer.cancel"),
            Some("Cancel")
        );
    }

    #[test]
    fn missing_or_blank_translation_falls_back_to_english() {
        let english = "a=Alpha\nb=Beta\nc=Gamma\n";
        let japanese = "a=アルファ\nb=  \n";
        assert_eq!(resolve(japanese, english, "a"), Some("アルファ"));
        assert_eq!(resolve(japanese, english, "b"), Some("Beta"));
        assert_eq!(resolve(japanese, english, "c"), Some("Gamma"));
        assert_eq!(resolve(japanese, english, "d"), None);
    }

    #[test]
    fn previously_fallback_error_kinds_have_distinct_localized_messages() {
        let cases = [
            (FilesErrorKind::NotFound, "files.error.not_found"),
            (FilesErrorKind::IsDirectory, "files.error.is_directory"),
            (
                FilesErrorKind::UnsupportedEntry,
                "files.error.unsupported_entry",
            ),
            (
                FilesErrorKind::ConfirmationRequired,
                "files.error.confirmation_required",
            ),
            (
                FilesErrorKind::InvalidConfirmation,
                "files.error.invalid_confirmation",
            ),
            (
                FilesErrorKind::ProviderFailure,
                "files.error.operation_failed",
            ),
            (FilesErrorKind::StorageFull, "files.error.operation_failed"),
            (
                FilesErrorKind::CorruptMetadata,
                "files.error.corrupt_metadata",
            ),
            (FilesErrorKind::ReadOnly, "files.error.read_only"),
        ];

        for (kind, key) in cases {
            let error = FilesError::new(kind);
            let expected_english = lookup(EN_US, key).expect("English error text exists");
            let expected_japanese = lookup(JA_JP, key).expect("Japanese error text exists");
            assert_eq!(error_message(Locale::EnUs, &error), expected_english);
            assert_eq!(error_message(Locale::JaJp, &error), expected_japanese);
            assert_ne!(
                expected_english,
                lookup(EN_US, "files.error.invalid_location").unwrap()
            );
            assert_ne!(
                expected_japanese,
                lookup(JA_JP, "files.error.invalid_location").unwrap()
            );
        }
    }
}
