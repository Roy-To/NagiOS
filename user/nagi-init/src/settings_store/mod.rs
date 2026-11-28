pub(crate) mod codec;
pub(crate) mod panel;
pub(crate) mod preferences;

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
pub(crate) mod password;

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
pub(crate) mod runtime;

#[cfg(any(target_os = "linux", all(test, target_os = "macos")))]
pub(crate) mod view;
