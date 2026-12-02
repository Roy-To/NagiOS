use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;

use ed25519_dalek::{Signer, SigningKey};
use nagi_package::{
    build_xapp, PackageView, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, SIGNATURE_BYTES,
};

mod app_manifest;

fn main() {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| usage("missing command"));
    match command.as_str() {
        "build-hello" => build_hello(&mut args, false),
        "build-signed-hello" => build_hello(&mut args, true),
        "manifest" => manifest_command(&mut args),
        "build-signed" => build_signed(&mut args),
        "info" => {
            let path = PathBuf::from(args.next().unwrap_or_else(|| usage("missing package path")));
            let bytes = read_bounded_file(&path, MAX_PACKAGE_BYTES)
                .unwrap_or_else(|error| panic!("read package: {error}"));
            let package = PackageView::parse(&bytes)
                .unwrap_or_else(|error| panic!("parse package: {error:?}"));
            println!(
                "{} {} {}",
                String::from_utf8_lossy(package.manifest().id()),
                String::from_utf8_lossy(package.manifest().version()),
                package.executable().len()
            );
        }
        _ => usage("unknown command"),
    }
}

fn usage(message: &str) -> ! {
    eprintln!("{message}\nusage: nagi-pkg build-hello <napp> [output] | build-signed-hello <napp> [output] | build-signed <manifest> <elf> <output> | info <package> | manifest validate <manifest.json>");
    std::process::exit(2)
}

fn manifest_command(args: &mut impl Iterator<Item = String>) {
    if args.next().as_deref() != Some("validate") {
        usage("manifest requires the `validate` subcommand");
    }
    let path = PathBuf::from(
        args.next()
            .unwrap_or_else(|| usage("missing manifest path")),
    );
    if args.next().is_some() {
        usage("too many manifest arguments");
    }
    let manifest = app_manifest::load_manifest(&path)
        .unwrap_or_else(|error| usage(&format!("invalid manifest: {error}")));
    println!(
        "PASS nagi-pkg manifest validate: {} AppId={} sdk={}.{}",
        path.display(),
        manifest.app_id.0,
        manifest.sdk_contract_version.major,
        manifest.sdk_contract_version.minor
    );
}

#[cfg(test)]
mod contract_tests;

/// RFC 8032 test-vector secret matching `TRUSTED_SIGNING_PUBLIC_KEY`, the
/// pinned Developer Preview signer. Production signing keys are out of scope.
const DEVELOPER_PREVIEW_SIGNING_SECRET: [u8; 32] = [
    0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c, 0xc4,
    0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae, 0x7f, 0x60,
];

/// Package a static Nagi ELF with its manifest (including `grant=` lines)
/// and sign it (ADR 0049).
fn build_signed(args: &mut impl Iterator<Item = String>) {
    let manifest_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| usage("missing manifest path"));
    let executable_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| usage("missing ELF executable path"));
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| usage("missing output path"));
    if args.next().is_some() {
        usage("too many arguments");
    }
    let mut manifest = read_bounded_file(&manifest_path, MAX_MANIFEST_BYTES)
        .unwrap_or_else(|error| panic!("read manifest: {error}"));
    // Manifests shared by several packages of one application omit
    // `entry=`; each package names its own ELF.
    if !manifest
        .split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(b"entry="))
    {
        let name = executable_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| usage("executable path has no file name"));
        if !manifest.ends_with(b"\n") {
            manifest.push(b'\n');
        }
        manifest.extend_from_slice(format!("entry={name}\n").as_bytes());
    }
    let executable = read_bounded_file(&executable_path, MAX_PACKAGE_BYTES)
        .unwrap_or_else(|error| panic!("read executable: {error}"));
    if executable.len() < 4 || &executable[..4] != b"\x7fELF" {
        usage("executable is not an ELF image");
    }
    let mut package = vec![0; MAX_PACKAGE_BYTES];
    let length = build_xapp(
        &manifest,
        &executable,
        b"",
        b"",
        b"Nagi OS first-party component\n",
        &[0; SIGNATURE_BYTES],
        &mut package,
    )
    .unwrap_or_else(|error| usage(&format!("cannot build package: {error:?}")));
    let signed_region = length - SIGNATURE_BYTES;
    let signature =
        SigningKey::from_bytes(&DEVELOPER_PREVIEW_SIGNING_SECRET).sign(&package[..signed_region]);
    package[signed_region..length].copy_from_slice(&signature.to_bytes());
    let parsed = PackageView::parse(&package[..length]).expect("generated package parses");
    if !parsed.is_signed() || parsed.executable() != executable.as_slice() {
        usage("package signature or executable verification failed");
    }
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("create output directory: {error}"));
    }
    fs::write(&output, &package[..length]).unwrap_or_else(|error| panic!("write package: {error}"));
    println!(
        "PASS nagi-pkg build signed: {} AppId={} grants={}",
        output.display(),
        parsed.manifest().app_id().0,
        parsed.manifest().grants().count()
    );
}

fn build_hello(args: &mut impl Iterator<Item = String>, signed: bool) {
    let executable_path = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| usage("missing NAPP executable path"));
    let output = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("out/artifacts/hello-nagi.xapp"));
    if args.next().is_some() {
        usage("too many arguments");
    }
    let executable = read_bounded_file(&executable_path, MAX_PACKAGE_BYTES)
        .unwrap_or_else(|error| panic!("read NAPP executable: {error}"));
    if executable.len() < 8 || &executable[..4] != b"NAPP" {
        usage("sample executable is not a NAPP artifact");
    }
    let mut package = vec![0; MAX_PACKAGE_BYTES];
    let empty_signature = [0; SIGNATURE_BYTES];
    let length = build_xapp(
        nagi_sdk::HELLO_MANIFEST,
        &executable,
        b"",
        b"",
        b"MIT\n",
        if signed { &empty_signature } else { &[] },
        &mut package,
    )
    .unwrap_or_else(|error| usage(&format!("cannot build package: {error:?}")));
    if signed {
        let signing_key = SigningKey::from_bytes(&DEVELOPER_PREVIEW_SIGNING_SECRET);
        let signed_region = length - SIGNATURE_BYTES;
        let signature = signing_key.sign(&package[..signed_region]);
        package[signed_region..length].copy_from_slice(&signature.to_bytes());
    }
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .unwrap_or_else(|error| panic!("create output directory: {error}"));
    }
    fs::write(&output, &package[..length]).unwrap_or_else(|error| panic!("write package: {error}"));
    let parsed = PackageView::parse(&package[..length]).expect("generated package parses");
    if parsed.manifest().app_id() != nagi_sdk::HELLO_APP_ID || (signed && !parsed.is_signed()) {
        usage("SDK/package identity or signature verification failed");
    }
    println!(
        "PASS nagi-pkg build{}: {} AppId={}",
        if signed { " signed" } else { "" },
        output.display(),
        parsed.manifest().app_id().0
    );
}

fn read_bounded_file(path: &std::path::Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    read_bounded(&mut file, limit)
}

fn read_bounded(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    // Allocate no more than the format limit. Probe one byte separately so an
    // oversized input is rejected without growing the package buffer.
    let mut bytes = vec![0; limit];
    let mut length = 0;
    while length < limit {
        let count = reader.read(&mut bytes[length..])?;
        if count == 0 {
            break;
        }
        length += count;
    }
    if length == limit {
        let mut extra = [0; 1];
        if reader.read(&mut extra)? != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "input exceeds its byte limit",
            ));
        }
    }
    bytes.truncate(length);
    Ok(bytes)
}

#[cfg(test)]
mod bounded_read_tests {
    use super::read_bounded;
    use std::io::{Cursor, ErrorKind};

    #[test]
    fn bounded_reader_accepts_limit_and_rejects_one_more_byte() {
        let mut exact = Cursor::new(b"1234");
        let bytes = read_bounded(&mut exact, 4).expect("exact limit");
        assert_eq!(bytes, b"1234");
        assert!(bytes.capacity() <= 4);

        let mut oversized = Cursor::new(b"12345");
        assert_eq!(
            read_bounded(&mut oversized, 4).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}
