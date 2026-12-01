#[cfg(target_os = "linux")]
fn main() {
    use std::process;

    let stream = match take_c3_files_surface_stream_at_entry() {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("nagi-files: inherited Desktop surface fd 3: {error}");
            process::exit(1);
        }
    };
    let Some(locale) = launch_locale(std::env::args_os().skip(1)) else {
        eprintln!("nagi-files: expected a system locale of en-US or ja-JP");
        process::exit(1);
    };
    let owner = match take_c3_files_owner_stream_at_entry() {
        Ok(owner) => owner,
        Err(error) => {
            eprintln!("nagi-files: inherited owner channel fd 4: {error}");
            process::exit(1);
        }
    };
    if let Err(error) = nagi_files::run_brokered_files_surface_session(stream, locale, owner) {
        eprintln!("nagi-files: Desktop surface session: {error}");
        process::exit(1);
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn take_c3_files_surface_stream_at_entry() -> std::io::Result<std::os::unix::net::UnixStream> {
    // SAFETY: `main` invokes this before any Files initialization or thread
    // creation. The C3 product launcher assigns exclusive ownership of the
    // Files surface endpoint to descriptor 3 for this process.
    unsafe { nagi_files_inherited_fd::take_c3_files_surface_stream() }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn take_c3_files_owner_stream_at_entry() -> std::io::Result<std::os::unix::net::UnixStream> {
    // SAFETY: this is the exact product entry, before spawning any threads.
    // C3 assigned and transferred the exclusive owner endpoint as fd 4.
    unsafe { nagi_files_inherited_fd::take_c3_files_owner_stream() }
}

#[cfg(any(target_os = "linux", test))]
fn launch_locale(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Option<nagi_files::localization::Locale> {
    use nagi_files::localization::Locale;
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

#[cfg(test)]
mod tests {
    use super::launch_locale;
    use nagi_files::localization::Locale;
    use std::ffi::OsString;

    #[test]
    fn product_launch_accepts_only_the_two_canonical_system_locales() {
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
    eprintln!("nagi-files-linux-product requires Linux");
    std::process::exit(1);
}
