//! M22.01: Files, Notes, Home, Search, Activity and Wayback use the common
//! identity types from `nagi-model` instead of local copies where that public
//! contract exists.

use std::fs;
use std::path::{Path, PathBuf};

use nagi_files::{
    Actor, CapabilityGrant, CapabilityRight, CapabilitySet, FileName, FilesService,
    InMemoryProvider, Location,
};
use nagi_history::activity::ActivityQuery;

/// Identity types defined by the public `nagi-model` contract.
const COMMON_TYPES: &[&str] = &[
    "UserId",
    "NodeId",
    "AppId",
    "AppSessionId",
    "ExecutionInstanceId",
    "SurfaceId",
    "WorkspaceId",
    "ObjectId",
    "TransactionId",
];

/// Source trees of the six first-party components named by M22.01.
const COMPONENTS: &[&str] = &[
    "apps/nagi-files/src",
    "user/nagi-notes/src",
    "user/nagi-home-search/src",
    "crates/nagi-home-owner-channel/src",
    "user/nagi-search/src",
    "crates/nagi-search-core/src",
    "crates/nagi-search-ipc/src",
    "user/nagi-history/src",
    "crates/nagi-wayback/src",
];

/// Local definitions that are kept on purpose. Each needs a reason that the
/// shared contract cannot be used yet.
const KNOWN_EXCEPTIONS: &[(&str, &str, &str)] = &[
    (
        "crates/nagi-wayback/src/model.rs",
        "TransactionId",
        // The Wayback ledger stores opaque string identifiers in its versioned
        // JSON schema. Moving it to the numeric id is a storage format change.
        "string ledger identifier in the stored Wayback schema",
    ),
    (
        "apps/nagi-files/src/model.rs",
        "TransactionId",
        // Same representation as nagi_model::TransactionId. Using the common
        // type needs nagi-model as a normal dependency of nagi-files, which
        // changes the lock files of user/nagi-init and the boot tools. Left
        // for the owners of those files; see the pull request.
        "duplicate of nagi_model::TransactionId; removal changes nagi-init lock file",
    ),
];

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn rust_files(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("read a component source directory") {
        let path = entry.expect("read a directory entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            found.push(path);
        }
    }
}

/// Returns the common type names that a line defines locally.
fn local_definitions(line: &str) -> Vec<&'static str> {
    let code = line.split("//").next().unwrap_or_default().trim_start();
    COMMON_TYPES
        .iter()
        .copied()
        .filter(|name| {
            let defines = |keyword: &str| {
                code.strip_prefix("pub ")
                    .or_else(|| code.strip_prefix("pub(crate) "))
                    .unwrap_or(code)
                    .strip_prefix(keyword)
                    .and_then(|rest| rest.strip_prefix(name))
                    .is_some_and(|rest| {
                        rest.is_empty() || rest.starts_with(['(', ' ', '{', '<', ';'])
                    })
            };
            defines("struct ")
                || defines("enum ")
                || code
                    .strip_prefix("opaque_id!(")
                    .is_some_and(|rest| rest.strip_prefix(name) == Some(");"))
        })
        .collect()
}

#[test]
fn first_party_components_do_not_redefine_common_identity_types() {
    let root = repository_root();
    let mut duplicates = Vec::new();
    let mut excepted = Vec::new();
    for component in COMPONENTS {
        let mut files = Vec::new();
        rust_files(&root.join(component), &mut files);
        assert!(!files.is_empty(), "{component} has no Rust sources");
        for file in files {
            let relative = file
                .strip_prefix(&root)
                .expect("source is inside the repository")
                .to_string_lossy()
                .replace('\\', "/");
            let source = fs::read_to_string(&file).expect("read a Rust source");
            for (number, line) in source.lines().enumerate() {
                for name in local_definitions(line) {
                    if KNOWN_EXCEPTIONS
                        .iter()
                        .any(|(path, kept, _)| *path == relative && *kept == name)
                    {
                        excepted.push((relative.clone(), name));
                    } else {
                        duplicates.push(format!("{relative}:{}: {name}", number + 1));
                    }
                }
            }
        }
    }
    assert!(
        duplicates.is_empty(),
        "local copies of nagi-model identity types: {duplicates:#?}"
    );
    // Every listed exception must still exist, so a removed copy also removes
    // its exception instead of leaving a silent allowance behind.
    for (path, name, reason) in KNOWN_EXCEPTIONS {
        assert!(
            excepted
                .iter()
                .any(|(file, kept)| file == path && kept == name),
            "stale exception {path} {name} ({reason})"
        );
    }
}

#[test]
fn the_guard_recognises_local_definitions_and_ignores_reexports() {
    assert_eq!(
        local_definitions("pub struct TransactionId(pub u64);"),
        ["TransactionId"]
    );
    assert_eq!(local_definitions("struct ObjectId {"), ["ObjectId"]);
    assert_eq!(
        local_definitions("opaque_id!(TransactionId);"),
        ["TransactionId"]
    );
    assert!(local_definitions("pub use nagi_model::TransactionId;").is_empty());
    assert!(local_definitions("pub type WorkspaceId = NagiWorkspaceId;").is_empty());
    assert!(local_definitions("pub struct TransactionIdRange;").is_empty());
    assert!(local_definitions("// pub struct ObjectId(u64);").is_empty());
}

#[test]
fn files_and_activity_transactions_carry_the_same_identity() {
    let mut provider = InMemoryProvider::new();
    let report = provider
        .insert_file(&Location::parse("report.txt").unwrap(), b"draft")
        .unwrap();
    let rights = CapabilitySet::from_grants(
        [
            CapabilityRight::Read,
            CapabilityRight::Enumerate,
            CapabilityRight::Rename,
        ]
        .map(|right| CapabilityGrant::allow(Location::root(), right)),
    );
    let mut service = FilesService::new(provider, rights);
    let (_, result) = service
        .rename(&report, &FileName::parse("final.txt").unwrap(), Actor::User)
        .unwrap();

    // Until Files uses the common type (see the exception above), its value
    // maps one to one onto the platform transaction that Activity queries.
    let common = nagi_model::TransactionId(result.transaction_id.0);
    let _query = ActivityQuery::default().transaction(common);
    assert_eq!(common.0, result.transaction_id.0);

    // Notes and Activity already use the common types; the compiler checks
    // that these are the same types, not look-alike copies.
    let _notes_workspace: nagi_notes::WorkspaceId = nagi_model::WorkspaceId(7);
    let _notes_object: nagi_notes::NoteId = nagi_model::ObjectId(8);
    let _history_transaction: nagi_model::TransactionId = nagi_history::activity::TransactionId(9);
    let _history_object: nagi_model::ObjectId = nagi_history::ObjectId(10);
}
