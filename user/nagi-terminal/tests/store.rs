use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use nagi_terminal::workspace::{
    resolve, DirWorkspace, EntryKind, Workspace, WorkspaceError, LIST_LIMIT, READ_LIMIT,
};

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base =
            std::env::temp_dir().join(format!("nagi-terminal-store-{}-{n}", std::process::id()));
        std::fs::create_dir_all(base.join("area")).unwrap();
        Self(base)
    }

    fn area(&self) -> PathBuf {
        self.0.join("area")
    }

    fn workspace(&self) -> DirWorkspace {
        DirWorkspace::new(self.area())
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn resolve_keeps_paths_inside_the_logical_root() {
    assert_eq!(resolve("/", "a/./b/../c"), Ok("/a/c".to_owned()));
    assert_eq!(resolve("/a", ".."), Ok("/".to_owned()));
    assert_eq!(
        resolve("/a", "../../../etc/passwd"),
        Ok("/etc/passwd".to_owned())
    );
    assert_eq!(resolve("/a", "/b//c/"), Ok("/b/c".to_owned()));
    assert_eq!(
        resolve("/", &"x/".repeat(40)),
        Err(WorkspaceError::PathTooLong)
    );
}

#[test]
fn logical_root_maps_to_the_area_and_not_its_parent() {
    let root = TempRoot::new();
    std::fs::write(root.0.join("outside.txt"), "secret").unwrap();
    let ws = root.workspace();
    let path = resolve("/", "../outside.txt").unwrap();
    assert_eq!(ws.kind(&path), Ok(None));
    assert_eq!(ws.read(&path), Err(WorkspaceError::NotFound));
}

#[test]
fn files_and_folders_are_created_listed_and_removed() {
    let root = TempRoot::new();
    let ws = root.workspace();
    ws.create_dir("/docs").unwrap();
    assert_eq!(ws.create_dir("/docs"), Err(WorkspaceError::AlreadyExists));
    ws.create_file("/docs/b.txt").unwrap();
    ws.create_file("/docs/a.txt").unwrap();
    std::fs::write(root.area().join("docs/a.txt"), "kept").unwrap();
    ws.create_file("/docs/a.txt").unwrap();
    assert_eq!(ws.read("/docs/a.txt"), Ok((b"kept".to_vec(), false)));
    let (entries, more) = ws.list("/docs").unwrap();
    assert_eq!(
        entries,
        [
            ("a.txt".to_owned(), EntryKind::File),
            ("b.txt".to_owned(), EntryKind::File)
        ]
    );
    assert!(!more);
    assert_eq!(ws.kind("/docs"), Ok(Some(EntryKind::Directory)));
    assert_eq!(ws.read("/docs"), Err(WorkspaceError::IsADirectory));
    assert_eq!(ws.remove_file("/docs"), Err(WorkspaceError::IsADirectory));
    ws.copy_file("/docs/a.txt", "/c.txt").unwrap();
    ws.rename("/c.txt", "/docs/c.txt").unwrap();
    ws.remove_file("/docs/b.txt").unwrap();
    let names: Vec<_> = ws
        .list("/docs")
        .unwrap()
        .0
        .into_iter()
        .map(|e| e.0)
        .collect();
    assert_eq!(names, ["a.txt", "c.txt"]);
    assert_eq!(
        ws.copy_file("/docs", "/x"),
        Err(WorkspaceError::IsADirectory)
    );
}

#[test]
fn links_are_never_followed() {
    let root = TempRoot::new();
    std::os::unix::fs::symlink(&root.0, root.area().join("escape")).unwrap();
    let ws = root.workspace();
    assert_eq!(ws.kind("/escape"), Err(WorkspaceError::Link));
    assert_eq!(ws.list("/escape"), Err(WorkspaceError::Link));
    assert_eq!(ws.read("/escape/area/x"), Err(WorkspaceError::Link));
    assert_eq!(ws.create_file("/escape/new"), Err(WorkspaceError::Link));
    assert!(!root.0.join("new").exists());
}

#[test]
fn reads_and_listings_are_bounded() {
    let root = TempRoot::new();
    std::fs::write(root.area().join("big.txt"), vec![b'x'; READ_LIMIT + 10]).unwrap();
    for n in 0..LIST_LIMIT {
        std::fs::write(root.area().join(format!("f{n:05}")), "").unwrap();
    }
    let ws = root.workspace();
    let (bytes, more) = ws.read("/big.txt").unwrap();
    assert_eq!((bytes.len(), more), (READ_LIMIT, true));
    let (entries, more) = ws.list("/").unwrap();
    assert_eq!((entries.len(), more), (LIST_LIMIT, true));
}
