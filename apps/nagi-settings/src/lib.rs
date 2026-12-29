#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(target_os = "linux")]
#[path = "../../../user/nagi-init/src/font.rs"]
#[allow(dead_code)]
mod font;
#[cfg(unix)]
#[allow(dead_code)]
mod owner_channel;
#[allow(dead_code)]
mod product_surface;
#[allow(dead_code)]
mod settings_store;
#[cfg(target_os = "linux")]
#[path = "../../../user/nagi-init/src/ui.rs"]
#[allow(dead_code)]
mod ui;

use std::{io, os::fd::RawFd, os::unix::net::UnixStream};

use nagi_desktop_surface_contract::DESKTOP_SURFACE_APP_ID;
use nagi_localization::Locale;
use nagi_sdk::AppId;

use settings_store::{
    codec::ProfileChoiceUpdate, panel::ProfileChoices, preferences::PreferencesError,
    runtime::PreferencesPersistence,
};

/// Fixed product identity signed into `org.nagi.settings.manifest`.
const PRODUCT_SETTINGS_APP_IDENTIFIER: &[u8] = b"org.nagi.settings";
pub const PRODUCT_SETTINGS_APP_ID: AppId = AppId::from_identifier(PRODUCT_SETTINGS_APP_IDENTIFIER);

/// The ordinary Desktop's routed identity. The C2 server still validates the
/// channel owner; this value is routing metadata and grants no authority.
pub const PRODUCT_DESKTOP_APP_ID: AppId = DESKTOP_SURFACE_APP_ID;

#[allow(dead_code)]
enum ProductSettingsProvider {
    Unavailable,
    OwnerChannel(owner_channel::OwnerChannelSettingsProvider),
}

impl PreferencesPersistence for ProductSettingsProvider {
    fn reload(&mut self) -> Result<settings_store::preferences::ReadPreferences, PreferencesError> {
        match self {
            Self::Unavailable => Err(PreferencesError::Unavailable),
            Self::OwnerChannel(provider) => provider.reload(),
        }
    }

    fn save(
        &mut self,
        preferences: settings_store::preferences::Preferences,
    ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
        match self {
            Self::Unavailable => Err(PreferencesError::Unavailable),
            Self::OwnerChannel(provider) => provider.save(preferences),
        }
    }

    fn profile_choices(&self, fallback: Locale) -> Option<ProfileChoices> {
        match self {
            Self::Unavailable => None,
            Self::OwnerChannel(provider) => provider.profile_choices(fallback),
        }
    }

    fn save_profile_choice(
        &mut self,
        fallback: Locale,
        choice: ProfileChoiceUpdate,
    ) -> Result<nagi_persistence_contract::Revision, PreferencesError> {
        match self {
            Self::Unavailable => Err(PreferencesError::Unavailable),
            Self::OwnerChannel(provider) => provider.save_profile_choice(fallback, choice),
        }
    }
}

/// Parse optional display metadata supplied by the Desktop.
#[cfg(unix)]
#[allow(dead_code)]
fn product_locale_from_args(
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
) -> Result<Locale, String> {
    use std::ffi::OsStr;

    let mut arguments = arguments.into_iter();
    let Some(option) = arguments.next() else {
        // Preserve the current first-party default when no C3 locale is wired.
        return Ok(Locale::EnUs);
    };
    if option.as_os_str() != OsStr::new("--locale") {
        return Err("unexpected Settings product argument".into());
    }
    let value = arguments
        .next()
        .ok_or_else(|| "--locale requires en-US or ja-JP".to_string())?;
    if arguments.next().is_some() {
        return Err("unexpected Settings product argument".into());
    }
    let value = value
        .to_str()
        .ok_or_else(|| "--locale requires en-US or ja-JP".to_string())?;
    Locale::parse(value).ok_or_else(|| "--locale requires en-US or ja-JP".into())
}

/// Product process entry. C3 supplies the connected C2 surface on inherited
/// FD 3. Until C1 supplies the Settings root and same-live-Session callbacks,
/// the visible panel is read/write unavailable: no path, raw FD, environment
/// value, development Session, or libnagi Session is used as a fallback.
#[cfg(all(
    unix,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "m10-desktop"
))]
pub fn run_product() -> Result<(), String> {
    let locale = product_locale_from_args(std::env::args_os().skip(1))?;
    let stream = take_inherited_surface_stream(3).map_err(|error| error.to_string())?;
    let owner_client = take_optional_inherited_owner_stream(4)
        .map_err(|error| error.to_string())?
        .map(owner_channel::shared_client);
    let open_client = owner_client.clone();
    let mut open = move || {
        Ok(match open_client.as_ref() {
            Some(client) => ProductSettingsProvider::OwnerChannel(
                owner_channel::OwnerChannelSettingsProvider::new(client.clone()),
            ),
            None => ProductSettingsProvider::Unavailable,
        })
    };
    let mut mirror_locale = move |locale| match owner_client.as_ref() {
        Some(client) => owner_channel::mirror_locale(client, locale),
        None => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "C1 Settings locale callback is not installed",
        )),
    };
    let mut change_password =
        |_current: &[u8], _next: &[u8]| settings_store::runtime::PasswordResult::Unavailable;
    // C3's canonical --locale is display input only. Without it, preserve the
    // established En-US fallback; neither value creates a Settings write path.
    let runtime = settings_store::runtime::SettingsRuntime {
        pre_login_locale: locale,
        open: &mut open,
        mirror_locale: &mut mirror_locale,
        change_password: &mut change_password,
    };
    run_with_settings_runtime(stream, runtime)
}

#[cfg(all(
    unix,
    target_os = "linux",
    target_arch = "x86_64",
    feature = "m10-desktop"
))]
fn run_with_settings_runtime<S>(
    stream: UnixStream,
    runtime: settings_store::runtime::SettingsRuntime<'_, S>,
) -> Result<(), String>
where
    S: PreferencesPersistence,
{
    let mut surface = product_surface::ProductSettingsClient::connect_from_inherited(
        runtime,
        stream,
        PRODUCT_SETTINGS_APP_IDENTIFIER,
    )
    .map_err(|error| format!("Settings surface setup failed: {error:?}"))?;
    surface
        .present_frame()
        .map_err(|error| format!("Settings frame failed: {error:?}"))?;

    loop {
        match surface
            .receive_input()
            .map_err(|error| format!("Settings input failed: {error:?}"))?
        {
            None | Some(product_surface::ProductSettingsAction::Close) => return Ok(()),
            Some(product_surface::ProductSettingsAction::Redraw(_)) => {
                surface
                    .present_frame()
                    .map_err(|error| format!("Settings frame failed: {error:?}"))?;
            }
            Some(product_surface::ProductSettingsAction::PasswordChangeRequested) => {
                // The C2 surface has no secure text-input event. Keep the
                // verifier off this path and explain the limitation in place
                // instead of closing the Settings process.
                surface.show_password_change_unavailable();
                surface
                    .present_frame()
                    .map_err(|error| format!("Settings frame failed: {error:?}"))?;
            }
            Some(product_surface::ProductSettingsAction::Ignored) => {}
        }
    }
}

#[cfg(unix)]
#[allow(dead_code)]
fn take_inherited_surface_stream(fd: RawFd) -> io::Result<UnixStream> {
    validate_connected_unix_stream_named(fd, "C3 surface descriptor")?;
    // SAFETY: validation above established that `fd` is an open, connected
    // AF_UNIX SOCK_STREAM supplied as the C3 inherited surface descriptor.
    // Ownership is transferred to the returned UnixStream exactly once.
    Ok(unsafe { <UnixStream as std::os::fd::FromRawFd>::from_raw_fd(fd) })
}

#[cfg(unix)]
#[allow(dead_code)]
fn validate_connected_unix_stream(fd: RawFd) -> io::Result<()> {
    validate_connected_unix_stream_named(fd, "C3 surface descriptor")
}

#[cfg(unix)]
fn validate_connected_unix_stream_named(fd: RawFd, descriptor: &str) -> io::Result<()> {
    let mut socket_type: libc::c_int = 0;
    let mut option_length = std::mem::size_of_val(&socket_type) as libc::socklen_t;
    // SAFETY: `fd` is borrowed only for the duration of the syscall and both
    // output pointers refer to initialized writable storage of the stated size.
    let socket_result = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut socket_type as *mut libc::c_int).cast(),
            &mut option_length,
        )
    };
    if socket_result != 0 {
        return Err(io::Error::last_os_error());
    }
    if socket_type != libc::SOCK_STREAM {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{descriptor} is not a stream socket"),
        ));
    }

    // SAFETY: zeroed sockaddr_storage is a valid output buffer, and the length
    // pointer matches its capacity. getpeername only inspects the borrowed fd.
    let mut peer: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut peer_length = std::mem::size_of_val(&peer) as libc::socklen_t;
    let peer_result = unsafe {
        libc::getpeername(
            fd,
            (&mut peer as *mut libc::sockaddr_storage).cast(),
            &mut peer_length,
        )
    };
    if peer_result != 0 {
        return Err(io::Error::last_os_error());
    }
    if peer.ss_family != libc::AF_UNIX as libc::sa_family_t {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{descriptor} is not AF_UNIX"),
        ));
    }
    Ok(())
}

#[cfg(unix)]
#[allow(dead_code)]
fn take_optional_inherited_owner_stream(fd: RawFd) -> io::Result<Option<UnixStream>> {
    match validate_connected_unix_stream_named(fd, "C3 Settings owner descriptor") {
        Ok(()) => {
            // SAFETY: validation established that FD 4 is an open, connected
            // AF_UNIX stream supplied exclusively for this Settings child.
            Ok(Some(unsafe {
                <UnixStream as std::os::fd::FromRawFd>::from_raw_fd(fd)
            }))
        }
        Err(error) if error.raw_os_error() == Some(libc::EBADF) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, os::fd::AsRawFd, os::unix::net::UnixStream, rc::Rc};

    use crate::product_surface::{ProductSettings, ProductSettingsAction, ProductSettingsInput};
    use crate::settings_store::{
        preferences::{Preferences, PreferencesError, ReadPreferences},
        runtime::{PasswordResult, PreferencesPersistence, SettingsRuntime},
    };
    use nagi_localization::Locale;
    use nagi_persistence_contract::Revision;

    use super::{
        product_locale_from_args, take_optional_inherited_owner_stream,
        validate_connected_unix_stream, ProductSettingsProvider, DESKTOP_SURFACE_APP_ID,
        PRODUCT_DESKTOP_APP_ID, PRODUCT_SETTINGS_APP_ID,
    };

    struct RejectedProvider {
        reads: Rc<Cell<usize>>,
        writes: Rc<Cell<usize>>,
    }

    impl PreferencesPersistence for RejectedProvider {
        fn reload(&mut self) -> Result<ReadPreferences, PreferencesError> {
            self.reads.set(self.reads.get() + 1);
            Err(PreferencesError::Unavailable)
        }

        fn save(&mut self, _preferences: Preferences) -> Result<Revision, PreferencesError> {
            self.writes.set(self.writes.get() + 1);
            Err(PreferencesError::Unavailable)
        }
    }

    #[test]
    fn product_identity_is_fixed_and_manifest_has_no_broad_grants() {
        let manifest = nagi_package::PackageManifest::parse(include_bytes!(
            "../manifests/org.nagi.settings.manifest"
        ))
        .expect("fixed Settings manifest parses");
        assert_eq!(manifest.id(), b"org.nagi.settings");
        assert_eq!(manifest.entry(), b"nagi-settings.elf");
        assert_eq!(manifest.grants().count(), 0);
        assert_eq!(PRODUCT_SETTINGS_APP_ID.0, manifest.app_id().0);
        assert_eq!(PRODUCT_DESKTOP_APP_ID, DESKTOP_SURFACE_APP_ID);
    }

    #[test]
    fn product_locale_argument_accepts_only_canonical_system_locales() {
        use std::ffi::OsString;

        for (arguments, expected) in [
            (&[][..], Ok(Locale::EnUs)),
            (&["--locale", "en-US"][..], Ok(Locale::EnUs)),
            (&["--locale", "ja-JP"][..], Ok(Locale::JaJp)),
            (&["--locale"][..], Err("--locale requires en-US or ja-JP")),
            (
                &["--locale", "ja"][..],
                Err("--locale requires en-US or ja-JP"),
            ),
            (
                &["--locale", "fr-FR"][..],
                Err("--locale requires en-US or ja-JP"),
            ),
            (
                &["--locale", "ja-JP", "extra"][..],
                Err("unexpected Settings product argument"),
            ),
            (
                &["--unknown"][..],
                Err("unexpected Settings product argument"),
            ),
        ] {
            let result = product_locale_from_args(arguments.iter().copied().map(OsString::from));
            match expected {
                Ok(locale) => assert_eq!(result, Ok(locale)),
                Err(message) => {
                    assert_eq!(result.as_ref().err().map(String::as_str), Some(message))
                }
            }
        }
    }

    #[test]
    fn c1_owner_absence_keeps_settings_read_write_and_secure_action_fail_closed() {
        let reads = Rc::new(Cell::new(0));
        let writes = Rc::new(Cell::new(0));
        let opens = Rc::new(Cell::new(0));
        let locale_mirrors = Rc::new(Cell::new(0));
        let password_calls = Rc::new(Cell::new(0));

        let mut open = {
            let reads = Rc::clone(&reads);
            let writes = Rc::clone(&writes);
            let opens = Rc::clone(&opens);
            move || {
                opens.set(opens.get() + 1);
                Ok(RejectedProvider {
                    reads: Rc::clone(&reads),
                    writes: Rc::clone(&writes),
                })
            }
        };
        let mut mirror_locale = {
            let calls = Rc::clone(&locale_mirrors);
            move |_locale| {
                calls.set(calls.get() + 1);
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "C1 unavailable",
                ))
            }
        };
        let mut change_password = {
            let calls = Rc::clone(&password_calls);
            move |_current: &[u8], _next: &[u8]| {
                calls.set(calls.get() + 1);
                PasswordResult::Unavailable
            }
        };
        let runtime = SettingsRuntime {
            pre_login_locale: product_locale_from_args(std::iter::empty()).unwrap(),
            open: &mut open,
            mirror_locale: &mut mirror_locale,
            change_password: &mut change_password,
        };

        let mut settings = ProductSettings::open(runtime);
        assert_eq!(settings.preferences().locale, Locale::EnUs);
        assert_eq!(opens.get(), 1);
        assert_eq!(reads.get(), 1);

        assert!(matches!(
            settings.handle_input(ProductSettingsInput::FocusNext),
            ProductSettingsAction::Redraw(_)
        ));
        // ReloadRequired blocks language changes but leaves the C1 request available.
        assert_eq!(
            settings.handle_input(ProductSettingsInput::Activate),
            ProductSettingsAction::Ignored
        );
        assert_eq!(settings.preferences().locale, Locale::EnUs);
        // Japanese -> Light -> Dark -> Password.
        for _ in 0..3 {
            assert!(matches!(
                settings.handle_input(ProductSettingsInput::FocusNext),
                ProductSettingsAction::Redraw(_)
            ));
        }
        assert_eq!(
            settings.handle_input(ProductSettingsInput::Activate),
            ProductSettingsAction::PasswordChangeRequested
        );
        assert_eq!(writes.get(), 0);
        assert_eq!(locale_mirrors.get(), 0);
        assert_eq!(password_calls.get(), 0);
    }

    #[test]
    fn canonical_product_locale_is_displayed_when_owner_read_is_unavailable() {
        use std::ffi::OsString;

        let reads = Rc::new(Cell::new(0));
        let writes = Rc::new(Cell::new(0));
        let mut open = {
            let reads = Rc::clone(&reads);
            let writes = Rc::clone(&writes);
            move || {
                Ok(RejectedProvider {
                    reads: Rc::clone(&reads),
                    writes: Rc::clone(&writes),
                })
            }
        };
        let mut mirror_locale = |_locale| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "C1 unavailable",
            ))
        };
        let mut change_password = |_current: &[u8], _next: &[u8]| PasswordResult::Unavailable;
        let locale =
            product_locale_from_args([OsString::from("--locale"), OsString::from("ja-JP")])
                .unwrap();
        let runtime = SettingsRuntime {
            pre_login_locale: locale,
            open: &mut open,
            mirror_locale: &mut mirror_locale,
            change_password: &mut change_password,
        };

        let mut settings = ProductSettings::open(runtime);
        assert_eq!(settings.preferences().locale, Locale::JaJp);
        assert_eq!(
            settings.handle_input(ProductSettingsInput::Activate),
            ProductSettingsAction::Ignored
        );
        assert_eq!(settings.preferences().locale, Locale::JaJp);
        assert_eq!(reads.get(), 1);
        assert_eq!(writes.get(), 0);
    }

    #[test]
    fn inherited_surface_input_must_be_a_connected_unix_stream() {
        let (socket, _peer) = UnixStream::pair().expect("unix stream pair");
        validate_connected_unix_stream(socket.as_raw_fd()).expect("connected AF_UNIX stream");

        let file = std::fs::File::open("/dev/null").expect("null device");
        assert!(validate_connected_unix_stream(file.as_raw_fd()).is_err());
        assert!(take_optional_inherited_owner_stream(i32::MAX)
            .expect("absent owner descriptor")
            .is_none());
    }

    #[test]
    fn missing_owner_channel_keeps_product_settings_persistence_unavailable() {
        let mut provider = ProductSettingsProvider::Unavailable;
        assert_eq!(provider.reload(), Err(PreferencesError::Unavailable));
        assert_eq!(
            provider.save(Preferences {
                locale: Locale::EnUs,
                theme: nagi_ui::ThemeMode::Light,
            }),
            Err(PreferencesError::Unavailable)
        );
    }
}
