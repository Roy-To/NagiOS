use nagi_installer::{ErrorKind, Installer};
use serde_json::json;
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
fn inventory_rejects_duplicate_package_map_keys_but_accepts_one_record() {
    const TRANSACTION_ID: &str = "00000000000000000000000000000000-00000000-0000000000000001";
    let root = Root::new();
    let installer = Installer::open(&root.0).unwrap();
    let record = serde_json::to_string(&json!({
        "app_id": "com.example.app",
        "version": "1.0.0",
        "active_location": format!("packages/com.example.app/versions/{TRANSACTION_ID}"),
        "transaction_id": TRANSACTION_ID,
        "required_capabilities": []
    }))
    .unwrap();
    let prefix = r#"{"schema_version":1,"generation":0,"packages":{"com.example.app":"#;
    let accepted = [prefix, &record, "}}"].concat();
    let duplicated = [prefix, &record, ",\"com.example.app\":", &record, "}}"].concat();
    let path = root.0.join("inventory.json");

    fs::write(&path, accepted).unwrap();
    assert_eq!(installer.inventory().unwrap().len(), 1);

    fs::write(&path, &duplicated).unwrap();
    let error = installer.inventory().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InventoryFailure);
    assert!(error.to_string().contains("duplicate JSON object key"));
    assert_eq!(fs::read(path).unwrap(), duplicated.as_bytes());
}

#[test]
fn recovery_rejects_duplicate_journal_keys_and_preserves_the_marker() {
    const TRANSACTION_ID: &str = "00000000000000000000000000000000-00000000-0000000000000001";
    let root = Root::new();
    let installer = Installer::open(&root.0).unwrap();
    let path = root.0.join(format!("transactions/{TRANSACTION_ID}.json"));
    let contents = [
        r#"{"schema_version":1,"transaction_id":""#,
        TRANSACTION_ID,
        r#"","operation":"install","app_id":"com.example.app","prior":null,"target":null,"staging_location":null,"phase":"created","phase":"created","failure":null}"#,
    ]
    .concat();
    fs::write(&path, &contents).unwrap();

    let error = installer.recover().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::RecoveryFailure);
    assert!(error.to_string().contains("duplicate JSON object key"));
    assert_eq!(fs::read(path).unwrap(), contents.as_bytes());
}
