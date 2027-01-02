//! Development only: takes the place of the Files executable in one
//! throwaway-key image. `tools/linux-boot/run_files_identity_probe.py` boots it.

#[cfg(unix)]
#[path = "../../dev/identity_probe.rs"]
mod identity_probe;

/// Keeps the window open. Escape closes it like the product Files window.
#[cfg(target_os = "linux")]
fn show_empty_files(
    surface: std::os::unix::net::UnixStream,
    locale: nagi_files::localization::Locale,
) -> std::io::Result<()> {
    use nagi_files::owner_channel::{
        dispatch, encode_message, read_message, MAX_REPLY, MAX_REQUEST,
    };
    use nagi_files::{
        CapabilityGrant, CapabilityRight, CapabilitySet, FilesService, InMemoryProvider, Location,
    };
    use std::io::Write;

    let (client, mut local_owner) = std::os::unix::net::UnixStream::pair()?;
    std::thread::spawn(move || {
        let list = CapabilityGrant::allow(Location::root(), CapabilityRight::Enumerate);
        let mut service =
            FilesService::new(InMemoryProvider::new(), CapabilitySet::from_grants([list]));
        while let Ok(request) = read_message(&mut local_owner, MAX_REQUEST) {
            let Ok(reply) = encode_message(&dispatch(&mut service, request), MAX_REPLY) else {
                return;
            };
            if local_owner.write_all(&reply).is_err() {
                return;
            }
        }
    });
    nagi_files::run_brokered_files_surface_session(surface, locale, client)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn main() -> std::io::Result<()> {
    use nagi_files::localization::Locale;
    use std::time::Duration;

    // SAFETY: first statements of the process, before any thread. The product
    // launcher gives this process fd 3 and fd 4 exactly as it does for Files.
    let (surface, mut owner) = unsafe {
        (
            nagi_files_inherited_fd::take_c3_files_surface_stream()?,
            nagi_files_inherited_fd::take_c3_files_owner_stream()?,
        )
    };
    let locale = if std::env::args_os().any(|argument| argument == "ja-JP") {
        Locale::JaJp
    } else {
        Locale::EnUs
    };
    std::thread::spawn(move || {
        let timeout = Some(Duration::from_secs(20));
        let result = owner
            .set_read_timeout(timeout)
            .and_then(|()| owner.set_write_timeout(timeout))
            .and_then(|()| identity_probe::run(&mut owner));
        match result {
            Ok(identity_probe::Outcome::ChannelClosed) => {
                // Leave the window up long enough for its first frame. The
                // runner can only launch again once this process is gone.
                std::thread::sleep(Duration::from_secs(2));
                std::process::exit(0);
            }
            Ok(identity_probe::Outcome::Crash) => {
                // As above, but the process dies of a signal.
                std::thread::sleep(Duration::from_secs(2));
                std::process::abort();
            }
            Ok(identity_probe::Outcome::Finished) => {}
            Err(error) => eprintln!("nagi-files: identity probe: {error}"),
        }
    });
    show_empty_files(surface, locale)
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-files-linux-identity-probe requires Linux");
    std::process::exit(1);
}
