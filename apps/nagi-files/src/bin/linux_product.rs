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
    if let Err(error) = nagi_files::run_files_surface_session(stream) {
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

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-files-linux-product requires Linux");
    std::process::exit(1);
}
