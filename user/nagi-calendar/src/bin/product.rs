#[cfg(target_os = "linux")]
fn main() {
    // SAFETY: this is the initial process entry and C3 assigns exclusive fd 3
    // to the connected Desktop stream for org.nagi.calendar.
    let result = unsafe {
        nagi_calendar_product::product::run_from_inherited_fd3(|runtime| {
            let ready = runtime.surface_ready();
            Err::<(), _>(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!(
                    "Calendar surface {} generation {} is ready, but the C1 Session-bound Calendar provider and product UI renderer are not connected",
                    ready.surface_id, ready.surface_generation
                ),
            ))
        })
    };
    if let Err(error) = result {
        eprintln!("nagi-calendar-product: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("nagi-calendar-product is available only on Linux");
    std::process::exit(78);
}
