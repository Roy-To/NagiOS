pub mod cli;
pub mod diff;
pub mod license;
pub mod model;
pub mod report;
pub mod sbom;
pub mod scan;

fn open_regular_input(
    path: &std::path::Path,
    reject_symlink: bool,
) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        // A path can change after its preliminary metadata check.
        let mut flags = libc::O_NONBLOCK;
        if reject_symlink {
            flags |= libc::O_NOFOLLOW;
        }
        options.custom_flags(flags);
    }
    #[cfg(not(unix))]
    if reject_symlink && std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "input must not be a symbolic link",
        ));
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "input must be a regular file",
        ));
    }
    Ok(file)
}
