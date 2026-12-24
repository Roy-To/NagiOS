//! Unsafe code is denied, not forbidden, so that adopting the inherited
//! surface descriptor and adding Terminal's own seccomp filter can allow it.
//! This keeps it to those three places.

use std::path::Path;

fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let name = path
                .strip_prefix(env!("CARGO_MANIFEST_DIR"))
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            found.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

#[test]
fn unsafe_code_is_allowed_only_where_descriptor_3_is_adopted_and_the_filter_is_added() {
    let mut found = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    let mut allowed: Vec<(String, usize)> = found
        .iter()
        .map(|(name, text)| (name.clone(), text.matches("allow(unsafe_code)").count()))
        .filter(|(_, count)| *count > 0)
        .collect();
    allowed.sort();
    assert_eq!(
        allowed,
        [
            ("src/bin/product.rs".to_owned(), 1),
            ("src/inherited.rs".to_owned(), 1),
            ("src/self_restrict.rs".to_owned(), 1),
        ]
    );
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
    assert!(manifest.contains("unsafe_code = \"deny\""));
}
