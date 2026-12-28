use std::io::{self, Write};
use std::path::Path;

use nagi_package::{PackageError, PackageView, MAX_PACKAGE_BYTES};

use crate::{read_host_input, XAPP_V1_HEADER_BYTES};

pub(super) fn read_package(path: &Path) -> Result<Vec<u8>, String> {
    read_host_input(path, MAX_PACKAGE_BYTES).map_err(|error| format!("read package: {error}"))
}

pub(super) fn parse_package(bytes: &[u8]) -> Result<PackageView<'_>, String> {
    PackageView::parse(bytes).map_err(|error| {
        use PackageError::*;
        let reason = match error {
            InvalidMagic => "invalid XAPP magic",
            UnsupportedVersion => "unsupported XAPP format version",
            Truncated if bytes.len() < XAPP_V1_HEADER_BYTES => "truncated XAPP header",
            Truncated => "XAPP section sizes do not match file length",
            Oversized => "declared XAPP size exceeds the 1048576-byte limit",
            EmptyExecutable => "XAPP executable is empty",
            InvalidManifest => "invalid XAPP metadata",
            MissingManifestField => "missing required XAPP metadata field",
            InvalidIdentity => "invalid XAPP metadata identifier",
            PathTraversal => "invalid XAPP metadata entry path",
            _ => "invalid XAPP package",
        };
        format!("parse package: {reason}")
    })
}

fn utf8<'a>(field: &str, value: &'a [u8]) -> Result<&'a str, String> {
    std::str::from_utf8(value).map_err(|_| format!("XAPP metadata {field} is not UTF-8"))
}

pub(super) fn print(path: &Path, json: bool) -> Result<(), String> {
    let bytes = read_package(path)?;
    let package = parse_package(&bytes)?;
    let manifest = package.manifest();
    let line = if json {
        serde_json::json!({
            "schema_version": 1,
            "id": utf8("id", manifest.id())?,
            "version": utf8("version", manifest.version())?,
            "entry": utf8("entry", manifest.entry())?,
            "payload_bytes": package.executable().len(),
            "resources_bytes": package.resources().len(),
            "schemas_bytes": package.schemas().len(),
            "license_bytes": package.license().len(),
            "signature_bytes": package.signature().len(),
            "grant_count": manifest.grants().count(),
        })
        .to_string()
    } else {
        format!(
            "{} {} {}",
            String::from_utf8_lossy(manifest.id()),
            String::from_utf8_lossy(manifest.version()),
            package.executable().len()
        )
    };
    writeln!(io::stdout().lock(), "{line}").map_err(|error| format!("write output: {error}"))
}
