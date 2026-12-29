#[cfg(target_os = "linux")]
fn main() {
    use nagi_notes::owner_channel::OwnerChannelNoteStore;
    use std::{process, sync::Arc};

    // SAFETY: C3 exclusively transfers the Notes Surface and owner channels
    // on fd 3 and 4. Each is taken once here, before starting any worker.
    let (surface, owner) = match unsafe {
        take_c3_stream(3).and_then(|surface| take_c3_stream(4).map(|owner| (surface, owner)))
    } {
        Ok(streams) => streams,
        Err(error) => {
            eprintln!("nagi-notes: inherited C3 channel: {error}");
            process::exit(1);
        }
    };
    let Some((locale, note)) = launch_options(std::env::args_os().skip(1)) else {
        eprintln!("nagi-notes: invalid Desktop launch options");
        process::exit(1);
    };
    let store = match OwnerChannelNoteStore::new(owner) {
        Ok(store) => Arc::new(store),
        Err(error) => {
            eprintln!("nagi-notes: C1 owner channel: {error}");
            process::exit(1);
        }
    };
    use nagi_notes::product_surface::{
        run_product_surface_session_opening_note, run_product_surface_session_with_store,
    };
    let result = match note {
        Some(note) => run_product_surface_session_opening_note(surface, locale, store, note),
        None => run_product_surface_session_with_store(surface, locale, Some(store)),
    };
    if let Err(error) = result {
        eprintln!("nagi-notes: Desktop surface session: {error}");
        process::exit(1);
    }
}

#[cfg(target_os = "linux")]
/// # Safety
/// The C3 launcher must have transferred exclusive ownership of this fd.
/// Only call once at product entry, before any other use of the descriptor.
unsafe fn take_c3_stream(
    fd: std::os::fd::RawFd,
) -> std::io::Result<std::os::unix::net::UnixStream> {
    use rustix::net::{getpeername, sockopt, AddressFamily, SocketType};
    use std::{
        io,
        os::fd::{FromRawFd, OwnedFd},
        os::unix::net::UnixStream,
    };

    // SAFETY: F_GETFD takes a descriptor number and doesn't dereference memory.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor exists and the caller transfers exclusive ownership.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    if sockopt::socket_domain(&fd)? != AddressFamily::UNIX
        || sockopt::socket_type(&fd)? != SocketType::STREAM
        || sockopt::socket_acceptconn(&fd)?
        || getpeername(&fd)?.is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "C3 Notes channel is not a connected AF_UNIX stream",
        ));
    }
    Ok(UnixStream::from(fd))
}

#[cfg(any(target_os = "linux", test))]
fn launch_options(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Option<(nagi_notes::Locale, Option<nagi_notes::ObjectId>)> {
    use std::ffi::OsStr;

    if arguments.next().as_deref() != Some(OsStr::new("--locale")) {
        return None;
    }
    let locale = match arguments.next()?.to_str()? {
        "en-US" => nagi_notes::Locale::EnUs,
        "ja-JP" => nagi_notes::Locale::JaJp,
        _ => return None,
    };
    let target = match arguments.next() {
        None => None,
        Some(flag) if flag == OsStr::new("--open-note") => {
            let selector = arguments.next()?;
            let selector = selector.to_str()?;
            let id = selector.parse::<u64>().ok()?;
            if id.to_string() != selector || arguments.next().is_some() {
                return None;
            }
            Some(nagi_notes::ObjectId(id))
        }
        Some(_) => return None,
    };
    Some((locale, target))
}

#[cfg(test)]
mod tests {
    use super::launch_options;
    use nagi_notes::Locale;
    use std::ffi::OsString;

    #[cfg(target_os = "linux")]
    #[test]
    fn product_inherited_channel_requires_a_connected_unix_stream() {
        use std::os::{
            fd::IntoRawFd,
            unix::net::{UnixDatagram, UnixStream},
        };

        let (stream, _peer) = UnixStream::pair().unwrap();
        // SAFETY: into_raw_fd transfers exclusive ownership to the helper.
        assert!(unsafe { super::take_c3_stream(stream.into_raw_fd()) }.is_ok());

        let (datagram, _peer) = UnixDatagram::pair().unwrap();
        // SAFETY: into_raw_fd transfers exclusive ownership to the helper.
        assert!(unsafe { super::take_c3_stream(datagram.into_raw_fd()) }.is_err());
    }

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
                launch_options(arguments.iter().copied().map(OsString::from)),
                expected.map(|locale| (locale, None))
            );
        }
    }

    #[test]
    fn product_launch_requires_one_canonical_note_selector() {
        for (suffix, expected) in [
            (&["--open-note", "42"][..], Some(nagi_notes::ObjectId(42))),
            (&["--open-note"][..], None),
            (&["--open-note", "+42"][..], None),
            (&["--open-note", "042"][..], None),
            (&["--open-note", "18446744073709551616"][..], None),
            (&["--open-note", "42", "--open-note", "43"][..], None),
        ] {
            let args = ["--locale", "en-US"]
                .into_iter()
                .chain(suffix.iter().copied());
            assert_eq!(
                launch_options(args.map(OsString::from)),
                expected.map(|id| (Locale::EnUs, Some(id))),
            );
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-notes-linux-product requires Linux");
    std::process::exit(1);
}
