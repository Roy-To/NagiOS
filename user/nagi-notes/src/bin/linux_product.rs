#[cfg(target_os = "linux")]
fn main() {
    use std::process;

    let stream = match take_c3_notes_surface_stream_at_entry() {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("nagi-notes: inherited Desktop surface fd 3: {error}");
            process::exit(1);
        }
    };
    let Some(locale) = launch_locale(std::env::args_os().skip(1)) else {
        eprintln!("nagi-notes: expected a system locale of en-US or ja-JP");
        process::exit(1);
    };
    if let Err(error) = nagi_notes::product_surface::run_product_surface_session(stream, locale) {
        eprintln!("nagi-notes: Desktop surface session: {error}");
        process::exit(1);
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn take_c3_notes_surface_stream_at_entry() -> std::io::Result<std::os::unix::net::UnixStream> {
    use std::{
        os::fd::FromRawFd,
        os::unix::net::UnixStream,
        sync::atomic::{AtomicBool, Ordering},
    };

    static FD3_TAKEN: AtomicBool = AtomicBool::new(false);
    if FD3_TAKEN.swap(true, Ordering::AcqRel) {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    // SAFETY: C3 transfers exclusive ownership of its connected Notes Surface
    // endpoint as fd 3. This is the first product-entry operation and occurs
    // before any thread or other Notes initialization is started.
    Ok(unsafe { UnixStream::from_raw_fd(3) })
}

#[cfg(any(target_os = "linux", test))]
fn launch_locale(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Option<nagi_notes::Locale> {
    use std::ffi::OsStr;

    if arguments.next().as_deref() != Some(OsStr::new("--locale")) {
        return None;
    }
    let locale = arguments.next()?;
    if arguments.next().is_some() {
        return None;
    }
    match locale.to_str()? {
        "en-US" => Some(nagi_notes::Locale::EnUs),
        "ja-JP" => Some(nagi_notes::Locale::JaJp),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::launch_locale;
    use nagi_notes::Locale;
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
    eprintln!("nagi-notes-linux-product requires Linux");
    std::process::exit(1);
}
