//! Home's product executable. The launcher starts it with `--locale en-US` or
//! `--locale ja-JP` and the Desktop surface stream on descriptor 3. When PID 1
//! also supplies the Home owner channel on descriptor 4, that channel supplies
//! the app list and carries the chosen app back after Home exits.

#[cfg(target_os = "linux")]
fn main() {
    use nagi_home_search::product::{run_owner_surface, run_surface, NoAppList, SessionEnd};
    use std::process::exit;
    use std::sync::Arc;

    let (stream, owner) = match take_inherited_streams_at_entry() {
        Ok(streams) => streams,
        Err(error) => {
            eprintln!("nagi-home: inherited streams: {error}");
            exit(1);
        }
    };
    let Some(locale) = launch_locale(std::env::args_os().skip(1)) else {
        eprintln!("nagi-home: expected --locale en-US or ja-JP");
        exit(1);
    };
    // No permission is granted to Home in the product yet, so it claims none.
    let result = match owner {
        Some(owner) => run_owner_surface(stream, owner, locale, Default::default()),
        None => run_surface(stream, locale, Arc::new(NoAppList), Default::default()),
    };
    match result {
        Ok(SessionEnd::Closed | SessionEnd::SurfaceClosed) => {}
        Ok(SessionEnd::Opened) => {}
        Ok(SessionEnd::Action(_)) => {
            eprintln!("nagi-home: nothing can carry out the chosen action");
            exit(1);
        }
        Err(error) => {
            eprintln!("nagi-home: surface: {error:?}");
            exit(1);
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn take_inherited_streams_at_entry() -> std::io::Result<(
    std::os::unix::net::UnixStream,
    Option<std::os::unix::net::UnixStream>,
)> {
    // SAFETY: this is the first thing `main` does, before any thread starts or
    // any other code touches descriptor 3 or optional descriptor 4, and the
    // launcher hands exclusive ownership to this process.
    unsafe { nagi_home_search::inherited::take_inherited_streams() }
}

#[cfg(any(target_os = "linux", test))]
fn launch_locale(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Option<nagi_home_search::Locale> {
    use nagi_home_search::Locale;
    use std::ffi::OsStr;

    if arguments.next().as_deref() != Some(OsStr::new("--locale")) {
        return None;
    }
    let code = arguments.next()?;
    if arguments.next().is_some() {
        return None;
    }
    match code.to_str()? {
        "en-US" => Some(Locale::EnUs),
        "ja-JP" => Some(Locale::JaJp),
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-home-product requires Linux");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::launch_locale;
    use nagi_home_search::Locale;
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
