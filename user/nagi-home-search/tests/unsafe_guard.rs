//! Unsafe code is denied except where Home takes its inherited surface
//! descriptor. This keeps it to those two places.

use std::path::Path;

fn count_allowed(dir: &Path, found: &mut Vec<(String, usize)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            count_allowed(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            let count = text.matches("allow(unsafe_code)").count();
            if count > 0 {
                let name = path.strip_prefix(env!("CARGO_MANIFEST_DIR")).unwrap();
                found.push((name.to_string_lossy().replace('\\', "/"), count));
            }
        }
    }
}

#[test]
fn unsafe_code_is_allowed_only_where_descriptor_3_is_taken() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    count_allowed(&root.join("src"), &mut found);
    found.sort();
    let expected = ["src/bin/product.rs", "src/inherited.rs"].map(|name| (name.to_owned(), 1));
    assert_eq!(found, expected);
    let manifest = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(manifest.contains("unsafe_code = \"deny\""));
}
