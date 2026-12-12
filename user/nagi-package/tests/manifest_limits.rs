use nagi_package::{build_xapp, PackageError, PackageManifest, MAX_MANIFEST_BYTES};

const REQUIRED: [&str; 4] = [
    "id=example.reader",
    "name=Reader",
    "version=1",
    "entry=reader",
];

fn rejects_without_output(manifest: &[u8], expected: PackageError) {
    assert_eq!(PackageManifest::parse(manifest), Err(expected));
    let mut output = [0xa5; MAX_MANIFEST_BYTES + 128];
    assert_eq!(
        build_xapp(manifest, b"app", b"", b"", b"", b"", &mut output),
        Err(expected)
    );
    assert!(output.iter().all(|&byte| byte == 0xa5));
}

#[test]
fn omitting_each_required_field_stops_package_construction() {
    PackageManifest::parse(REQUIRED.join("\n").as_bytes()).unwrap();
    for index in 0..REQUIRED.len() {
        let mut fields = REQUIRED.to_vec();
        fields.remove(index);
        rejects_without_output(
            fields.join("\n").as_bytes(),
            PackageError::MissingManifestField,
        );
    }
}

#[test]
fn manifest_limit_counts_even_ignored_blank_lines() {
    let mut manifest = REQUIRED.join("\n").into_bytes();
    let expected = PackageManifest::parse(&manifest).unwrap();
    manifest.resize(MAX_MANIFEST_BYTES, b'\n');
    assert_eq!(PackageManifest::parse(&manifest), Ok(expected));
    manifest.push(b'\n');
    rejects_without_output(&manifest, PackageError::InvalidManifest);
}
