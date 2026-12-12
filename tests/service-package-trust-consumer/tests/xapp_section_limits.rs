//! Host-only, unsigned XAPP v1 section boundaries.
use nagi_package::{build_xapp, PackageError, PackageView, MAX_PACKAGE_BYTES};

const MANIFEST: &[u8] =
    b"id=org.nagi.fixture\nname=Fixture\nversion=1.0.0\nentry=fixture.elf\nsurfaces=compact\n";

fn check_section_limit(index: usize) {
    let limit = usize::from(u16::MAX);
    let payload: Vec<u8> = (0..=u16::MAX).map(|n| (n % 251) as u8).collect();
    let mut sections: [&[u8]; 3] = [b"asset", b"schema", b"MIT"];
    let mut output = vec![0; MAX_PACKAGE_BYTES];

    // Keep both neighbors distinct so a misplaced boundary is visible.
    sections[index] = &payload[..limit];
    let [resources, schemas, license] = sections;
    let len = build_xapp(
        MANIFEST,
        b"app",
        resources,
        schemas,
        license,
        &[],
        &mut output,
    )
    .expect("a section may fill its u16 length field");
    let view = PackageView::parse(&output[..len]).expect("parse the complete package");
    assert_eq!(view.executable(), b"app");
    assert_eq!(view.resources(), resources);
    assert_eq!(view.schemas(), schemas);
    assert_eq!(view.license(), license);
    assert!(view.signature().is_empty());

    sections[index] = &payload;
    let [resources, schemas, license] = sections;
    output.fill(0xa5);
    assert_eq!(
        build_xapp(
            MANIFEST,
            b"app",
            resources,
            schemas,
            license,
            &[],
            &mut output
        ),
        Err(PackageError::Oversized)
    );
    assert!(output.iter().all(|&byte| byte == 0xa5));
}

#[test]
fn resources_use_the_full_u16_range_without_wrapping() {
    check_section_limit(0);
}

#[test]
fn schemas_use_the_full_u16_range_without_wrapping() {
    check_section_limit(1);
}

#[test]
fn license_uses_the_full_u16_range_without_wrapping() {
    check_section_limit(2);
}
