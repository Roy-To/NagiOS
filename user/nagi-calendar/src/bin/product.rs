#[cfg(any(target_os = "linux", test))]
use nagi_localization::Locale;

#[cfg(target_os = "linux")]
fn main() {
    let Some(locale) = launch_locale(std::env::args_os().skip(1)) else {
        eprintln!("nagi-calendar-product: expected --locale en-US or ja-JP");
        std::process::exit(1);
    };

    // SAFETY: this is the initial product entry. C3 assigns fd 3 to the
    // Desktop surface and fd 4 to this Calendar child's owner endpoint.
    let result = unsafe {
        nagi_calendar_product::product::run_from_inherited_fds(|mut runtime, owner_channel| {
            if runtime.install_owner_channel(owner_channel).is_ok() {
                return runtime.run_agenda(locale);
            }
            runtime.present_unavailable_screen(locale)?;
            runtime.wait_until_closed()
        })
    };
    if let Err(error) = result {
        eprintln!("nagi-calendar-product: {error}");
        std::process::exit(1);
    }
}

#[cfg(any(target_os = "linux", test))]
fn launch_locale(mut arguments: impl Iterator<Item = std::ffi::OsString>) -> Option<Locale> {
    use std::ffi::OsStr;

    if arguments.next().as_deref() != Some(OsStr::new("--locale")) {
        return None;
    }
    let code = arguments.next()?;
    if arguments.next().is_some() {
        return None;
    }
    Locale::parse(code.to_str()?)
}

#[cfg(test)]
mod tests {
    use super::launch_locale;
    use nagi_localization::Locale;
    use std::ffi::OsString;

    #[test]
    fn product_launch_accepts_only_canonical_system_locales() {
        for (arguments, expected) in [
            (&["--locale", "en-US"][..], Some(Locale::EnUs)),
            (&["--locale", "ja-JP"][..], Some(Locale::JaJp)),
            (&[][..], None),
            (&["--locale"][..], None),
            (&["--locale", "ja"][..], None),
            (&["--locale", "fr-FR"][..], None),
            (&["--locale", "ja-JP", "extra"][..], None),
        ] {
            assert_eq!(
                launch_locale(arguments.iter().copied().map(OsString::from)),
                expected
            );
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-calendar-product is available only on Linux");
    std::process::exit(78);
}
