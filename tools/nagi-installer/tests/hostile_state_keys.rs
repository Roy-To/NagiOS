use nagi_installer::{ErrorKind, Installer};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

struct Root(PathBuf);

impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "nagi-hostile-state-keys-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn inventory_rejects_duplicate_keys_at_root_and_inside_package_records() {
    let duplicate_in_inventory =
        r#"{"schema_version":1,"generation":0,"generation":1,"packages":{}}"#;
    let duplicate_in_package = r#"{"schema_version":1,"generation":0,"packages":{"com.example.app":{"app_id":"com.example.app","app_id":"com.example.app","version":"1.0.0","active_location":"packages/com.example.app/versions/00000000000000000000000000000000-00000000-0000000000000001","transaction_id":"00000000000000000000000000000000-00000000-0000000000000001","required_capabilities":[]}}}"#;

    for contents in [duplicate_in_inventory, duplicate_in_package] {
        let root = Root::new();
        let installer = Installer::open(&root.0).unwrap();
        let path = root.0.join("inventory.json");
        fs::write(&path, contents).unwrap();

        assert_eq!(
            installer.inventory().unwrap_err().kind(),
            ErrorKind::InventoryFailure
        );
        assert_eq!(fs::read(path).unwrap(), contents.as_bytes());
    }
}

#[test]
fn recovery_rejects_duplicate_journal_keys_and_preserves_the_marker() {
    let root = Root::new();
    let installer = Installer::open(&root.0).unwrap();
    let path = root.0.join("transactions/duplicate.json");
    let contents = r#"{"schema_version":1,"transaction_id":"00000000000000000000000000000000-00000000-0000000000000001","operation":"install","app_id":"com.example.app","prior":null,"target":null,"staging_location":null,"phase":"created","phase":"created","failure":null}"#;
    fs::write(&path, contents).unwrap();

    assert_eq!(
        installer.recover().unwrap_err().kind(),
        ErrorKind::RecoveryFailure
    );
    assert_eq!(fs::read(path).unwrap(), contents.as_bytes());
}
