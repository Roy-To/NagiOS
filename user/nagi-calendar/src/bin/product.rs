#[cfg(target_os = "linux")]
fn main() {
    // SAFETY: this is the initial process entry and C3 assigns exclusive fd 3
    // to the connected Desktop stream for org.nagi.calendar.
    let result = unsafe {
        nagi_calendar_product::product::run_from_inherited_fd3(|runtime| {
            let mut runtime = runtime;
            runtime.present_unavailable_screen()?;
            runtime.wait_until_closed()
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
