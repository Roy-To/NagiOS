pub(crate) mod codec;
pub(crate) mod panel;
pub(crate) mod preferences;

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "linux-settings-surface"
))]
pub(crate) mod surface;

#[cfg(any(
    all(target_os = "linux", linux_task24_settings),
    all(target_os = "linux", feature = "m10-desktop"),
    all(test, target_os = "macos")
))]
pub(crate) mod password;

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
pub(crate) mod runtime;

#[cfg(any(
    all(target_os = "linux", feature = "m10-desktop"),
    all(test, target_os = "macos")
))]
pub(crate) mod view;
