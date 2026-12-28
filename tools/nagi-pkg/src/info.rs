use std::io::{self, Write};
use std::path::Path;

use nagi_package::{PackageView, MAX_PACKAGE_BYTES};

fn utf8(value: &[u8]) -> Result<&str, String> {
    std::str::from_utf8(value).map_err(|_| "manifest field is not UTF-8".to_owned())
}

pub(super) fn print(path: &Path, json: bool) -> Result<(), String> {
    let bytes = super::read_bounded_file(path, MAX_PACKAGE_BYTES)
        .map_err(|error| format!("read package: {error}"))?;
    let package =
        PackageView::parse(&bytes).map_err(|error| format!("parse package: {error:?}"))?;
    let manifest = package.manifest();
    let line = if json {
        serde_json::json!({
            "schema_version": 1,
            "id": utf8(manifest.id())?,
            "version": utf8(manifest.version())?,
            "entry": utf8(manifest.entry())?,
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
