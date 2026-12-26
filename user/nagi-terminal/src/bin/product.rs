//! Terminal's product executable. PID 1 starts it with `--locale en-US` or
//! `--locale ja-JP` and the Desktop surface stream on descriptor 3. Adding
//! it to the boot image and app list is the launch work in design unit 3.
//!
//! The first thing it does is add its own seccomp filter, so it cannot start
//! a program (`nagi_terminal::self_restrict`). If that fails it stops with
//! code 1 before it reads descriptor 3 or draws anything.

#[cfg(target_os = "linux")]
fn main() {
    use nagi_terminal::app::RunEnd;
    use std::process::exit;

    if let Err(error) = nagi_terminal::self_restrict::deny_new_programs() {
        eprintln!("nagi-terminal: could not add the seccomp filter: {error}");
        exit(1);
    }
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
        Ok(end) => {
            if matches!(end, RunEnd::InputFailed | RunEnd::FrameFailed) {
                eprintln!("nagi-terminal: stopped: {end:?}");
            }
            exit(nagi_terminal::product::exit_code(end));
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
    // SAFETY: this runs in `main` right after the seccomp filter is added,
    // before any thread starts or any other code touches descriptor 3, and
    // PID 1 hands descriptor 3 to this process alone.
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
