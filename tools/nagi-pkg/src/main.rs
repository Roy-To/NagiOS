use std::env;
use std::ffi::OsString;
use std::fmt::Display;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signer, SigningKey};
use nagi_package::{
    build_xapp, PackageView, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, SIGNATURE_BYTES,
};

mod app_manifest;
mod info;
mod unsigned;

const XAPP_V1_HEADER_BYTES: usize = 24;

fn main() {
    let mut args = env::args_os().skip(1);
    let command = args
        .next()
        .unwrap_or_else(|| usage("missing command"))
        .into_string()
        .unwrap_or_else(|_| usage("unknown command"));
    match command.as_str() {
        "plan" | "compare" => {
            let paths: Vec<PathBuf> = args.map(PathBuf::from).collect();
            let result = match (command.as_str(), paths.as_slice()) {
                ("plan", [manifest, payload]) => unsigned::plan(manifest, payload),
                ("compare", [manifest, payload, saved]) => {
                    unsigned::compare(manifest, payload, saved)
                }
                _ => usage(
                    "expected plan <manifest> <payload> or compare <manifest> <payload> <package>",
                ),
            };
            if let Err(error) = result {
                eprintln!("{command} failed: {error}");
                std::process::exit(1);
            }
        }
        "build" => {
            let paths: Vec<PathBuf> = args.map(PathBuf::from).collect();
            let [manifest, payload, output] = paths.as_slice() else {
                usage("expected manifest, payload and output");
            };
            if let Err(error) = unsigned::build(manifest, payload, output) {
                eprintln!("build failed: {error}");
                std::process::exit(1);
            }
            println!("built unsigned XAPP (host only, payload not executed)");
        }
        "build-hello" => build_hello(&mut args, false),
        "build-signed-hello" => build_hello(&mut args, true),
        "manifest" => manifest_command(&mut args),
        "build-signed" => build_signed(&mut args),
        "info" => {
            let paths: Vec<_> = args.collect();
            let (json, path) = match paths.as_slice() {
                [flag, path] if flag == "--json" => (true, path),
                [flag, path] if flag == "--" => (false, path),
                [path] if !path.as_encoded_bytes().starts_with(b"--") => (false, path),
                _ => usage("expected info [--json | --] <package>"),
            };
            if let Err(error) = info::print(Path::new(path), json) {
                eprintln!("info failed: {error}");
                std::process::exit(1);
            }
        }
        _ => usage("unknown command"),
    }
}

fn usage(message: &str) -> ! {
    eprintln!("{message}\nusage: nagi-pkg plan <manifest.json> <payload> | compare <manifest.json> <payload> <package> | build <manifest.json> <payload> <output> | build-hello <napp> [output] | build-signed-hello <napp> [output] | build-signed <manifest> <elf> <output> | info [--json | --] <package> | manifest validate <manifest.json>");
    std::process::exit(2)
}

fn fail(context: &str, error: impl Display) -> ! {
    eprintln!("{context}: {error}");
    std::process::exit(1)
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|character| {
            if character.is_control() || matches!(character, '\u{2028}' | '\u{2029}') {
                character.escape_default().to_string()
            } else {
                character.to_string()
            }
        })
        .collect()
}

fn manifest_command(args: &mut impl Iterator<Item = OsString>) {
    if !args
        .next()
        .is_some_and(|subcommand| subcommand == "validate")
    {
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
        display_path(&path),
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
fn build_signed(args: &mut impl Iterator<Item = OsString>) {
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
        .unwrap_or_else(|error| fail("read manifest", error));
    // Manifests shared by several packages of one application omit
    // `entry=`; each package names its own ELF.
    let name = executable_path.file_name().and_then(|name| name.to_str());
    append_default_entry(&mut manifest, name).unwrap_or_else(|message| usage(&message));
    let executable = read_bounded_file(&executable_path, MAX_PACKAGE_BYTES)
        .unwrap_or_else(|error| fail("read executable", error));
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
    let parsed = PackageView::parse(&package[..length])
        .unwrap_or_else(|error| fail("verify generated package", format_args!("{error:?}")));
    if !parsed.is_signed() || parsed.executable() != executable.as_slice() {
        usage("package signature or executable verification failed");
    }
    write_package(&output, &package[..length]);
    println!(
        "PASS nagi-pkg build signed: {} AppId={} grants={}",
        display_path(&output),
        parsed.manifest().app_id().0,
        parsed.manifest().grants().count()
    );
}

fn build_hello(args: &mut impl Iterator<Item = OsString>, signed: bool) {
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
        .unwrap_or_else(|error| fail("read NAPP executable", error));
    // Keep the sample commands aligned with execute_napp in
    // user/nagi-init/src/m16_package.rs. Generic build accepts opaque bytes.
    if executable.len() < 8 || &executable[..4] != b"NAPP" {
        usage("sample executable is not a NAPP artifact");
    }
    if executable[4] != 1 || executable[5] != 1 {
        usage("unsupported M16 NAPP version or operation");
    }
    let length = usize::from(u16::from_le_bytes([executable[6], executable[7]]));
    if length == 0 || executable.len() - 8 != length {
        usage("empty or inconsistent M16 NAPP body length");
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
    let parsed = PackageView::parse(&package[..length])
        .unwrap_or_else(|error| fail("verify generated package", format_args!("{error:?}")));
    if parsed.manifest().app_id() != nagi_sdk::HELLO_APP_ID || (signed && !parsed.is_signed()) {
        usage("SDK/package identity or signature verification failed");
    }
    write_package(&output, &package[..length]);
    println!(
        "PASS nagi-pkg build{}: {} AppId={}",
        if signed { " signed" } else { "" },
        display_path(&output),
        parsed.manifest().app_id().0
    );
}

fn write_package(output: &Path, package: &[u8]) {
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent).unwrap_or_else(|error| fail("create output directory", error));
    }
    fs::write(output, package).unwrap_or_else(|error| fail("write package", error));
}

fn read_bounded_file(path: &std::path::Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    read_bounded(&mut file, limit)
}

// The host inspection paths size their buffer from the opened file. The
// metadata is only a hint. Reads still detect EOF, growth and oversize inputs.
fn read_host_input(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let mut file = fs::File::open(path)?;
    let hint = file.metadata()?.len();
    let too_large = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("input exceeds the {limit}-byte limit"),
        )
    };
    if hint > limit as u64 {
        return Err(too_large());
    }

    let mut bytes = vec![0; hint as usize];
    let mut length = 0;
    loop {
        if length == bytes.len() {
            let mut next = [0];
            if read_retrying_interrupts(&mut file, &mut next)? == 0 {
                return Ok(bytes);
            }
            if length == limit {
                return Err(too_large());
            }
            let new_len = (length * 2).max(4096).min(limit);
            bytes.reserve_exact(new_len - length);
            bytes.resize(new_len, 0);
            bytes[length] = next[0];
            length += 1;
        } else {
            let count = read_retrying_interrupts(&mut file, &mut bytes[length..])?;
            if count == 0 {
                bytes.truncate(length);
                return Ok(bytes);
            }
            length += count;
        }
    }
}

fn read_retrying_interrupts(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
}

fn read_bounded(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    // Allocate no more than the format limit. Probe one byte separately so an
    // oversized input is rejected without growing the package buffer.
    let mut bytes = vec![0; limit];
    let mut length = 0;
    while length < limit {
        let count = read_retrying_interrupts(reader, &mut bytes[length..])?;
        if count == 0 {
            break;
        }
        length += count;
    }
    if length == limit && read_retrying_interrupts(reader, &mut [0; 1])? != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "input exceeds its byte limit",
        ));
    }
    bytes.truncate(length);
    Ok(bytes)
}

fn append_default_entry(manifest: &mut Vec<u8>, name: Option<&str>) -> Result<(), String> {
    if manifest
        .split(|byte| *byte == b'\n')
        .any(|line| line.starts_with(b"entry="))
    {
        return Ok(());
    }
    let name = name.ok_or_else(|| "executable path has no file name".to_owned())?;
    let entry = format!("entry={name}\n");
    let separator_length = if manifest.ends_with(b"\n") { 0 } else { 1 };
    let completed_length = manifest
        .len()
        .checked_add(separator_length)
        .and_then(|length| length.checked_add(entry.len()));
    if completed_length.is_none_or(|length| length > MAX_MANIFEST_BYTES) {
        return Err(format!(
            "manifest byte limit ({MAX_MANIFEST_BYTES}) exceeded after adding entry"
        ));
    }
    if separator_length != 0 {
        manifest.push(b'\n');
    }
    manifest.extend_from_slice(entry.as_bytes());
    Ok(())
}

#[cfg(test)]
mod bounded_read_tests {
    use super::read_bounded;
    use std::io::{self, Cursor, ErrorKind, Read};

    struct InterruptOnCalls<R> {
        inner: R,
        calls: usize,
        interrupt_on: Vec<usize>,
    }

    impl<R> InterruptOnCalls<R> {
        fn new(inner: R, interrupt_on: &[usize]) -> Self {
            Self {
                inner,
                calls: 0,
                interrupt_on: interrupt_on.to_vec(),
            }
        }
    }

    impl<R: Read> Read for InterruptOnCalls<R> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.interrupt_on.contains(&self.calls) {
                return Err(io::Error::from(ErrorKind::Interrupted));
            }
            self.inner.read(buffer)
        }
    }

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

    #[test]
    fn bounded_reader_retries_interrupted_reads_and_probe() {
        let mut reader = InterruptOnCalls::new(Cursor::new(b"1234"), &[1, 3]);
        let bytes = read_bounded(&mut reader, 4).expect("retry interrupted reads");
        assert_eq!(bytes, b"1234");
    }

    #[test]
    fn bounded_reader_preserves_short_reads_through_repeated_interruptions() {
        let chunks = b"ab".as_slice().chain(b"cd".as_slice());
        // Interrupt twice between chunks, then once during the overflow probe.
        let mut reader = InterruptOnCalls::new(chunks, &[2, 3, 5]);
        assert_eq!(read_bounded(&mut reader, 4).unwrap(), b"abcd");
        assert_eq!(reader.calls, 6);
    }

    #[test]
    fn bounded_reader_propagates_errors_during_body_and_probe() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(ErrorKind::BrokenPipe.into())
            }
        }

        // With space left the error comes from the body, at the limit from the probe.
        for limit in [3, 2] {
            let mut reader = b"ab".as_slice().chain(Broken);
            assert_eq!(
                read_bounded(&mut reader, limit).unwrap_err().kind(),
                ErrorKind::BrokenPipe
            );
        }
    }

    #[test]
    fn bounded_reader_probes_only_one_extra_byte_even_at_zero_limit() {
        assert!(read_bounded(&mut io::empty(), 0).unwrap().is_empty());
        for limit in [0, 2, 4] {
            let mut reader = Cursor::new(b"abcdef");
            assert_eq!(
                read_bounded(&mut reader, limit).unwrap_err().kind(),
                ErrorKind::InvalidData
            );
            assert_eq!(reader.position(), limit as u64 + 1);
        }
    }

    #[test]
    fn bounded_reader_retries_interrupted_probe_before_rejecting_oversize() {
        let mut reader = InterruptOnCalls::new(Cursor::new(b"12345"), &[2]);
        assert_eq!(
            read_bounded(&mut reader, 4).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[cfg(test)]
mod manifest_completion_tests {
    use super::append_default_entry;
    use nagi_package::MAX_MANIFEST_BYTES;

    #[test]
    fn default_entry_completes_only_within_manifest_limit() {
        let suffix_length = b"\nentry=x\n".len();
        let mut manifest = vec![b'a'; MAX_MANIFEST_BYTES - suffix_length];
        append_default_entry(&mut manifest, Some("x")).expect("entry fits exact limit");
        assert_eq!(manifest.len(), MAX_MANIFEST_BYTES);
        assert!(manifest.ends_with(b"\nentry=x\n"));

        let mut at_limit_without_entry = vec![b'a'; MAX_MANIFEST_BYTES];
        let before = at_limit_without_entry.clone();
        let error = append_default_entry(&mut at_limit_without_entry, Some("x"))
            .expect_err("entry must not exceed manifest limit");
        assert!(error.contains("manifest byte limit"));
        assert_eq!(at_limit_without_entry, before);
    }

    #[test]
    fn existing_entry_at_manifest_limit_is_preserved() {
        let mut manifest = b"entry=existing.elf\n".to_vec();
        manifest.resize(MAX_MANIFEST_BYTES, b'#');
        let before = manifest.clone();
        append_default_entry(&mut manifest, None).expect("existing entry fits");
        assert_eq!(manifest, before);
    }
}
