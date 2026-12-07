mod build_support;

use std::env;
use std::fs;
use std::path::PathBuf;

const MANIFEST_ENV: &str = "NAGI_LOGIN_PACKAGE_MANIFEST";

fn main() {
    println!("cargo:rerun-if-env-changed={MANIFEST_ENV}");
    let product = env::var_os(MANIFEST_ENV).is_some();
    let manifest = env::var_os(MANIFEST_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"))
                .join("../../../user/nagi-init/manifests/org.nagi.dev.task24-login.manifest")
        });
    println!("cargo:rerun-if-changed={}", manifest.display());
    let bytes = fs::read(&manifest).unwrap_or_else(|error| {
        panic!(
            "could not read Login package manifest {}: {error}",
            manifest.display()
        )
    });
    let package_id = build_support::package_identity(&bytes, product).unwrap_or_else(|error| {
        panic!(
            "Login package manifest {} rejected: {error:?}",
            manifest.display()
        )
    });
    println!("cargo:rustc-env=NAGI_LOGIN_PACKAGE_ID={package_id}");
}
