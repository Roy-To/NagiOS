//! Terminal's product executable. PID 1 starts it with `--locale en-US` or
//! `--locale ja-JP` and the Desktop surface stream on descriptor 3. Adding
//! it to the boot image and app list is the launch work in design unit 3.

#[cfg(target_os = "linux")]
fn main() {
    use nagi_terminal::app::RunEnd;
    use std::process::exit;

    let stream = match take_surface_stream_at_entry() {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("nagi-terminal: inherited surface fd 3: {error}");
            exit(1);
        }
    };
    let Some(locale) = launch_locale(std::env::args_os().skip(1)) else {
        eprintln!("nagi-terminal: expected --locale en-US or ja-JP");
        exit(1);
    };
    match nagi_terminal::product::run_surface(stream, locale) {
        Ok(RunEnd::Exited { code }) => exit(code),
        // The Desktop closed the surface, for example on logout.
        Ok(RunEnd::InputClosed) => exit(0),
        Ok(end) => {
            eprintln!("nagi-terminal: stopped: {end:?}");
            exit(1);
        }
        Err(error) => {
            eprintln!("nagi-terminal: surface: {error:?}");
            exit(1);
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn take_surface_stream_at_entry() -> std::io::Result<std::os::unix::net::UnixStream> {
    // SAFETY: this runs first in `main`, before any thread starts, and PID 1
    // hands descriptor 3 to this process alone.
    unsafe { nagi_terminal::inherited::take_surface_stream() }
}

#[cfg(any(target_os = "linux", test))]
fn launch_locale(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Option<nagi_localization::Locale> {
    use std::ffi::OsStr;

    if arguments.next().as_deref() != Some(OsStr::new("--locale")) {
        return None;
    }
    let code = arguments.next()?;
    if arguments.next().is_some() {
        return None;
    }
    nagi_localization::Locale::parse(code.to_str()?)
}

#[cfg(test)]
mod tests {
    use super::launch_locale;
    use nagi_localization::Locale;
    use std::ffi::OsString;

    #[test]
    fn launch_accepts_only_the_two_system_locales() {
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
    eprintln!("nagi-terminal-product requires Linux");
    std::process::exit(1);
}
