//! Malformed application manifests and XAPP package containers.
//!
//! Every accepted manifest must keep the guarantees later install and launch
//! steps rely on, and must survive a rebuild from its own fields unchanged.

use nagi_model::AppId;
use nagi_package::{build_xapp, PackageManifest, PackageView, MAX_PACKAGE_GRANTS};

/// Parse `data` as a manifest and as a whole package, then check what was
/// accepted.
pub fn check(data: &[u8]) {
    if let Ok(manifest) = PackageManifest::parse(data) {
        check_accepted(&manifest);
        check_wrapped(data, &manifest);
    }
    if let Ok(view) = PackageView::parse(data) {
        check_accepted(&view.manifest());
        let sections = view.executable().len()
            + view.resources().len()
            + view.schemas().len()
            + view.license().len()
            + view.signature().len();
        assert!(
            sections < data.len(),
            "sections must leave room for header and manifest"
        );
        assert!(!view.executable().is_empty());
        // Signature checking must cope with any section lengths.
        let _ = view.is_signed();
    }
}

fn check_accepted(manifest: &PackageManifest) {
    let id = manifest.id();
    assert!(!id.is_empty());
    assert!(id
        .iter()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_')));
    assert_eq!(manifest.app_id(), AppId::from_identifier(id));

    let entry = manifest.entry();
    assert!(!entry.contains(&b'/') && !entry.contains(&b'\\'));
    assert!(!entry.windows(2).any(|pair| pair == b".."));

    for field in [manifest.name(), manifest.version(), entry] {
        assert!(!field.is_empty());
        assert!(!field
            .iter()
            .any(|byte| matches!(byte, b'\0' | b'\r' | b'\n')));
    }

    let grants: Vec<&[u8]> = manifest.grants().collect();
    assert!(grants.len() <= MAX_PACKAGE_GRANTS);
    for (index, grant) in grants.iter().enumerate() {
        assert!(grant.first().is_some_and(u8::is_ascii_lowercase));
        assert!(!grants[..index].contains(grant), "duplicate grant accepted");
    }
    assert!(manifest.supports_surfaces() < 8);

    let rebuilt = PackageManifest::parse(&canonical_text(manifest))
        .expect("a manifest rebuilt from accepted fields must parse");
    assert_eq!(&rebuilt, manifest);
}

fn canonical_text(manifest: &PackageManifest) -> Vec<u8> {
    let mut text = Vec::new();
    for (key, value) in [
        (&b"id"[..], manifest.id()),
        (b"name", manifest.name()),
        (b"version", manifest.version()),
        (b"entry", manifest.entry()),
    ] {
        text.extend_from_slice(key);
        text.push(b'=');
        text.extend_from_slice(value);
        text.push(b'\n');
    }
    let surfaces = [(1, "compact"), (2, "medium"), (4, "expanded")]
        .iter()
        .filter(|(flag, _)| manifest.supports_surfaces() & flag != 0)
        .map(|(_, name)| *name)
        .collect::<Vec<_>>();
    if !surfaces.is_empty() {
        text.extend_from_slice(format!("surfaces={}\n", surfaces.join(",")).as_bytes());
    }
    for grant in manifest.grants() {
        text.extend_from_slice(b"grant=");
        text.extend_from_slice(grant);
        text.push(b'\n');
    }
    text
}

fn check_wrapped(text: &[u8], manifest: &PackageManifest) {
    let mut package = vec![0; text.len() + 64];
    let length = build_xapp(text, b"\x7fELF", b"", b"", b"", b"", &mut package)
        .expect("an accepted manifest must fit a package");
    let view = PackageView::parse(&package[..length]).expect("built package must parse");
    assert_eq!(&view.manifest(), manifest);
    assert!(!view.is_signed());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate::variations;

    const VALID: &[u8] = b"id=org.nagi.terminal\nname=Terminal\nversion=0.2.0\n\
entry=nagi-terminal\nsurfaces=compact,expanded\ngrant=files.search\ngrant=notify.post\n";

    fn package(manifest: &[u8]) -> Vec<u8> {
        let mut output = vec![0; manifest.len() + 128];
        let length = build_xapp(
            manifest,
            b"\x7fELF",
            b"r",
            b"s",
            b"l",
            &[7; 64],
            &mut output,
        )
        .expect("seed package builds");
        output.truncate(length);
        output
    }

    #[test]
    fn valid_seed_is_accepted_and_rebuilds() {
        let manifest = PackageManifest::parse(VALID).expect("seed manifest parses");
        assert_eq!(manifest.grants().count(), 2);
        check(VALID);
        check(&package(VALID));
    }

    #[test]
    fn malformed_manifests_and_packages_keep_their_guarantees() {
        let package = package(VALID);
        let seeds: [&[u8]; 6] = [
            VALID,
            &package,
            b"id=a\nname=a\nversion=1\nentry=a\r\n",
            b"id=A\nname=x\nversion=1\nentry=../x\ngrant=a\ngrant=a\n",
            b"id=a\nname=\xe3\x81\x82\nversion=1\nentry=a\nsurfaces=medium,medium\n",
            b"XAPP\x01\0\0\0\xff\xff\xff\xff\xff\xff",
        ];
        for input in variations(&seeds, 4000) {
            check(&input);
        }
    }
}
