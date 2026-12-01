#[cfg(target_os = "linux")]
fn main() {
    use std::process;

    let stream = match nagi_files_inherited_fd::take_c3_files_surface_stream() {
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

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-files-linux-product requires Linux");
    std::process::exit(1);
}
