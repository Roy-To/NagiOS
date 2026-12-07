use std::{env, fs, path::PathBuf};

use nagi_package::{build_xapp, PackageManifest, PackageView, MAX_PACKAGE_BYTES, SIGNATURE_BYTES};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let manifest_path = PathBuf::from(
        args.next()
            .ok_or("usage: nagi-calendar-package-prep MANIFEST ELF OUTPUT_DIR")?,
    );
    let elf_path = PathBuf::from(
        args.next()
            .ok_or("usage: nagi-calendar-package-prep MANIFEST ELF OUTPUT_DIR")?,
    );
    let output_dir = PathBuf::from(
        args.next()
            .ok_or("usage: nagi-calendar-package-prep MANIFEST ELF OUTPUT_DIR")?,
    );
    if args.next().is_some() {
        return Err("usage: nagi-calendar-package-prep MANIFEST ELF OUTPUT_DIR".into());
    }

    let manifest = fs::read(&manifest_path)?;
    let parsed = PackageManifest::parse(&manifest)
        .map_err(|error| std::io::Error::other(format!("manifest: {error:?}")))?;
    if parsed.id() != b"org.nagi.calendar"
        || parsed.entry() != b"nagi-calendar-product"
        || parsed.supports_surfaces() != 1
        || parsed.grants().next().is_some()
    {
        return Err("manifest identity, entry, or minimum-grant check failed".into());
    }
    let executable = fs::read(&elf_path)?;
    if executable.is_empty() {
        return Err("product ELF is empty".into());
    }

    let package_capacity = 24usize
        .checked_add(manifest.len())
        .and_then(|length| length.checked_add(executable.len()))
        .and_then(|length| length.checked_add(SIGNATURE_BYTES))
        .ok_or("XAPP size overflow")?;
    if package_capacity > MAX_PACKAGE_BYTES {
        return Err(format!(
            "XAPP requires {package_capacity} bytes, above the existing {MAX_PACKAGE_BYTES}-byte package limit"
        )
        .into());
    }

    let mut package = vec![0; package_capacity];
    let package_len = build_xapp(
        &manifest,
        &executable,
        &[],
        &[],
        &[],
        &[0; SIGNATURE_BYTES],
        &mut package,
    )
    .map_err(|error| std::io::Error::other(format!("build XAPP: {error:?}")))?;
    package.truncate(package_len);
    let parsed_package = PackageView::parse(&package)
        .map_err(|error| std::io::Error::other(format!("parse XAPP: {error:?}")))?;
    if parsed_package.manifest().id() != b"org.nagi.calendar"
        || parsed_package.executable() != executable
        || parsed_package.signature().iter().any(|byte| *byte != 0)
    {
        return Err(
            "built XAPP did not preserve the fixed manifest, ELF, and placeholder signature".into(),
        );
    }
    let preimage_len = package_len
        .checked_sub(SIGNATURE_BYTES)
        .ok_or("package is shorter than the signature placeholder")?;

    fs::create_dir(&output_dir)?;
    fs::write(output_dir.join("org.nagi.calendar.manifest"), manifest)?;
    fs::write(output_dir.join("nagi-calendar-product.elf"), executable)?;
    fs::write(output_dir.join("unsigned-placeholder.xapp"), &package)?;
    fs::write(
        output_dir.join("calendar.xapp.signing-preimage"),
        &package[..preimage_len],
    )?;
    println!("XAPP placeholder bytes: {package_len}");
    println!("signature preimage bytes: {preimage_len}");
    println!("signature placeholder bytes: {SIGNATURE_BYTES}");
    println!("No signing key was opened or used.");
    Ok(())
}
