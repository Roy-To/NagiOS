//! App-local visibility facade for the existing Settings session modules.
//!
//! The implementation remains in `user/nagi-init`. These declarations only
//! make the existing session entry points available to the standalone
//! Settings process without changing persistence or authority behavior.

#[path = "../../../user/nagi-init/src/settings_store/codec.rs"]
pub(crate) mod codec;
#[path = "../../../user/nagi-init/src/settings_store/panel.rs"]
pub(crate) mod panel;
#[path = "../../../user/nagi-init/src/settings_store/preferences.rs"]
pub(crate) mod preferences;

#[path = "../../../user/nagi-init/src/settings_store/password.rs"]
pub(crate) mod password;

#[path = "../../../user/nagi-init/src/settings_store/runtime.rs"]
pub(crate) mod runtime;

#[cfg(all(target_os = "linux", target_arch = "x86_64", feature = "m10-desktop"))]
#[path = "../../../user/nagi-init/src/settings_store/surface.rs"]
pub(crate) mod surface;

pub(crate) fn open_session_with_unavailable_locale<'a, S: runtime::PreferencesPersistence>(
    runtime: runtime::SettingsRuntime<'a, S>,
    unavailable_locale: nagi_localization::Locale,
) -> runtime::SettingsSession<'a, S> {
    runtime::SettingsSession::open_with_unavailable_locale(runtime, unavailable_locale)
}
