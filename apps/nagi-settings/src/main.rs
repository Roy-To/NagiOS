fn main() {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    if let Err(error) = nagi_settings::run_product() {
        eprintln!("nagi-settings: {error}");
        std::process::exit(78);
    }

    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    {
        eprintln!("nagi-settings: product entry requires x86_64 Linux");
        std::process::exit(69);
    }
}
