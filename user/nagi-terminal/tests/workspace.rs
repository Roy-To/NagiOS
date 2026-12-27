use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nagi_localization::Locale;
use nagi_terminal::scrollback::LineKind;
use nagi_terminal::workspace::{DirWorkspace, LIST_LIMIT, READ_LIMIT};
use nagi_terminal::{Outcome, State, Terminal};

struct TempRoot(PathBuf);

impl TempRoot {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("nagi-terminal-{}-{n}", std::process::id()));
        std::fs::create_dir_all(base.join("area")).unwrap();
        Self(base)
    }

    fn area(&self) -> PathBuf {
        self.0.join("area")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn terminal(root: &Path) -> Terminal {
    Terminal::with_workspace(
        Locale::EnUs,
        Box::new(DirWorkspace::new(root.to_path_buf())),
    )
}

fn run(terminal: &mut Terminal, line: &str) -> Option<Outcome> {
    terminal.submit(line)
}

fn last(terminal: &Terminal) -> (LineKind, String) {
    let line = terminal.scrollback().lines().last().unwrap();
    (line.kind, line.text.clone())
}

#[test]
fn folders_and_files_stay_in_the_terminal_area() {
    let root = TempRoot::new();
    std::fs::write(root.0.join("outside.txt"), "secret").unwrap();
    let mut t = terminal(&root.area());
    assert_eq!(run(&mut t, "mkdir docs"), Some(Outcome::Succeeded));
    assert_eq!(run(&mut t, "cd docs"), Some(Outcome::Succeeded));
    assert_eq!(run(&mut t, "touch a.txt b.txt"), Some(Outcome::Succeeded));
    run(&mut t, "pwd");
    assert_eq!(last(&t), (LineKind::Output, "/docs".to_owned()));
    assert_eq!(run(&mut t, "ls"), Some(Outcome::Succeeded));
    assert_eq!(last(&t).1, "b.txt");
    for _ in 0..3 {
        run(&mut t, "cd ..");
    }
    run(&mut t, "pwd");
    assert_eq!(last(&t).1, "/");
    run(&mut t, "ls");
    assert_eq!(last(&t).1, "docs/");
    assert_eq!(run(&mut t, "cat ../outside.txt"), Some(Outcome::Failed));
    assert_eq!(
        last(&t),
        (
            LineKind::Error,
            "/outside.txt: no such file or folder".to_owned()
        )
    );
    assert!(root.area().join("docs/a.txt").is_file());
    assert_eq!(run(&mut t, "cd docs/a.txt"), Some(Outcome::Failed));
    assert_eq!(run(&mut t, "mkdir docs"), Some(Outcome::Failed));
    assert_eq!(last(&t).1, "/docs: already exists");
}

#[test]
fn touch_keeps_an_existing_file_and_refuses_an_existing_folder() {
    let root = TempRoot::new();
    let file = root.area().join("existing.txt");
    let folder = root.area().join("docs");
    std::fs::write(&file, "keep").unwrap();
    std::fs::create_dir(&folder).unwrap();
    let mut t = terminal(&root.area());

    assert_eq!(run(&mut t, "touch existing.txt"), Some(Outcome::Succeeded));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    assert_eq!(run(&mut t, "touch docs"), Some(Outcome::Failed));
    assert_eq!(last(&t).0, LineKind::Error);
    assert!(folder.is_dir());
}

#[test]
fn links_are_refused_and_host_paths_are_never_shown() {
    let root = TempRoot::new();
    std::os::unix::fs::symlink(&root.0, root.area().join("escape")).unwrap();
    let mut t = terminal(&root.area());
    assert_eq!(run(&mut t, "ls escape"), Some(Outcome::Failed));
    assert_eq!(run(&mut t, "cat escape/area/x"), Some(Outcome::Failed));
    assert_eq!(last(&t).1, "/escape/area/x: refused because it is a link");
    let host = root.0.to_string_lossy().into_owned();
    assert!(t.scrollback().lines().all(|l| !l.text.contains(&host)));
}

#[test]
fn cat_sanitizes_and_truncates_large_files() {
    let root = TempRoot::new();
    std::fs::write(root.area().join("esc.txt"), "a\u{1b}[2Jb\n").unwrap();
    std::fs::write(root.area().join("big.txt"), vec![b'x'; READ_LIMIT + 10]).unwrap();
    let mut t = terminal(&root.area());
    run(&mut t, "cat esc.txt");
    assert!(t.scrollback().lines().any(|l| l.text == "a\u{241b}[2Jb"));
    assert_eq!(run(&mut t, "cat big.txt"), Some(Outcome::Succeeded));
    assert_eq!(last(&t).0, LineKind::Notice);
    assert!(last(&t).1.contains(&READ_LIMIT.to_string()));
}

#[test]
fn ls_truncates_large_folders() {
    let root = TempRoot::new();
    for n in 0..LIST_LIMIT + 1 {
        std::fs::write(root.area().join(format!("f{n:05}")), "").unwrap();
    }
    let mut t = terminal(&root.area());
    assert_eq!(run(&mut t, "ls"), Some(Outcome::Succeeded));
    assert_eq!(last(&t).0, LineKind::Notice);
    let shown = t
        .scrollback()
        .lines()
        .filter(|l| l.kind == LineKind::Output)
        .count();
    assert_eq!(shown, LIST_LIMIT);
}

#[test]
fn rm_deletes_only_after_y() {
    let root = TempRoot::new();
    let file = root.area().join("a.txt");
    std::fs::write(&file, "keep").unwrap();
    let mut t = terminal(&root.area());
    assert_eq!(run(&mut t, "rm a.txt"), Some(Outcome::AwaitingConfirmation));
    assert_eq!(t.state(), State::Confirming);
    assert_eq!(run(&mut t, "yes"), Some(Outcome::Cancelled));
    assert!(file.exists());
    assert_eq!(t.state(), State::Ready);
    run(&mut t, "rm a.txt");
    assert_eq!(
        t.handle_key(nagi_terminal::Key::CtrlC),
        Some(Outcome::Interrupted)
    );
    assert!(file.exists());
    run(&mut t, "rm a.txt");
    assert_eq!(run(&mut t, "y"), Some(Outcome::Succeeded));
    assert!(!file.exists());
    std::fs::create_dir(root.area().join("dir")).unwrap();
    assert_eq!(run(&mut t, "rm dir"), Some(Outcome::Failed));
    assert_eq!(run(&mut t, "rm missing"), Some(Outcome::Failed));
}

#[test]
fn cp_and_mv_confirm_before_replacing() {
    let root = TempRoot::new();
    let area = root.area();
    std::fs::write(area.join("a.txt"), "new").unwrap();
    std::fs::write(area.join("b.txt"), "old").unwrap();
    std::fs::create_dir(area.join("dir")).unwrap();
    let mut t = terminal(&area);
    assert_eq!(run(&mut t, "cp a.txt c.txt"), Some(Outcome::Succeeded));
    assert_eq!(std::fs::read_to_string(area.join("c.txt")).unwrap(), "new");
    assert_eq!(
        run(&mut t, "cp a.txt b.txt"),
        Some(Outcome::AwaitingConfirmation)
    );
    assert_eq!(run(&mut t, "n"), Some(Outcome::Cancelled));
    assert_eq!(std::fs::read_to_string(area.join("b.txt")).unwrap(), "old");
    run(&mut t, "cp a.txt b.txt");
    assert_eq!(run(&mut t, "y"), Some(Outcome::Succeeded));
    assert_eq!(std::fs::read_to_string(area.join("b.txt")).unwrap(), "new");
    assert_eq!(run(&mut t, "mv c.txt dir"), Some(Outcome::Succeeded));
    assert!(area.join("dir/c.txt").is_file());
    assert_eq!(
        run(&mut t, "mv a.txt dir/c.txt"),
        Some(Outcome::AwaitingConfirmation)
    );
    assert_eq!(run(&mut t, "y"), Some(Outcome::Succeeded));
    assert!(!area.join("a.txt").exists());
    assert_eq!(run(&mut t, "cp dir x"), Some(Outcome::Failed));
    assert_eq!(run(&mut t, "cp a.txt"), Some(Outcome::Failed));
}

#[test]
fn workspace_messages_follow_the_selected_language() {
    let root = TempRoot::new();
    let mut t = Terminal::with_workspace(Locale::JaJp, Box::new(DirWorkspace::new(root.area())));
    run(&mut t, "cat nothing");
    assert_eq!(last(&t).1, "/nothing: ファイルまたはフォルダがありません");
}

#[test]
fn help_lists_workspace_commands_once_an_area_is_given() {
    let root = TempRoot::new();
    let mut t = terminal(&root.area());
    t.submit("help");
    assert!(t.scrollback().lines().any(|l| l.text.starts_with("rm ")));
    assert!(!t.scrollback().lines().any(|l| l.text.starts_with("nagi ")));
}

#[test]
fn a_refused_answer_declines_the_pending_delete() {
    let root = TempRoot::new();
    let file = root.area().join("a.txt");
    std::fs::write(&file, "keep").unwrap();
    let mut t = terminal(&root.area());
    run(&mut t, "rm a.txt");
    assert_eq!(run(&mut t, "y\u{200b}"), Some(Outcome::Cancelled));
    assert_eq!(t.state(), State::Ready);
    assert!(file.exists());
}

fn lines(terminal: &Terminal) -> Vec<(LineKind, String)> {
    terminal
        .scrollback()
        .lines()
        .map(|line| (line.kind, line.text.clone()))
        .collect()
}

#[test]
fn rm_lists_each_target_once_before_asking() {
    let root = TempRoot::new();
    std::fs::write(root.area().join("a"), "1").unwrap();
    std::fs::write(root.area().join("x, y"), "2").unwrap();
    let mut t = terminal(&root.area());
    assert_eq!(
        run(&mut t, "rm a 'x, y' a ./a"),
        Some(Outcome::AwaitingConfirmation)
    );
    let shown = lines(&t);
    let n = shown.len();
    assert_eq!(shown[n - 3], (LineKind::Output, "/a".to_owned()));
    assert_eq!(shown[n - 2], (LineKind::Output, "/x, y".to_owned()));
    assert_eq!(shown[n - 1].0, LineKind::Notice);
    assert!(shown[n - 1].1.contains("2 files"), "{:?}", shown[n - 1]);
    assert_eq!(run(&mut t, "y"), Some(Outcome::Succeeded));
    assert!(!root.area().join("a").exists());
    assert!(!root.area().join("x, y").exists());
}

#[test]
fn moving_the_current_folder_moves_the_current_location_with_it() {
    let root = TempRoot::new();
    std::fs::create_dir_all(root.area().join("old/inner")).unwrap();
    let mut t = terminal(&root.area());
    run(&mut t, "cd old/inner");
    assert_eq!(run(&mut t, "mv /old /new"), Some(Outcome::Succeeded));
    run(&mut t, "pwd");
    assert_eq!(last(&t), (LineKind::Output, "/new/inner".to_owned()));
    assert_eq!(run(&mut t, "touch here"), Some(Outcome::Succeeded));
    assert!(root.area().join("new/inner/here").exists());
}

#[test]
fn cp_and_mv_refuse_the_same_file_and_non_files_before_asking() {
    let root = TempRoot::new();
    let area = root.area();
    std::fs::write(area.join("a.txt"), "keep").unwrap();
    std::fs::hard_link(area.join("a.txt"), area.join("b.txt")).unwrap();
    let mut t = terminal(&area);
    for line in ["cp a.txt b.txt", "mv a.txt b.txt"] {
        assert_eq!(run(&mut t, line), Some(Outcome::Failed), "{line}");
        assert_eq!(
            last(&t),
            (LineKind::Error, "/b.txt: this is the same file".to_owned())
        );
    }
    assert!(area.join("a.txt").exists() && area.join("b.txt").exists());
    let fifo = area.join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    if made.is_ok_and(|status| status.success()) {
        assert_eq!(run(&mut t, "cp pipe new"), Some(Outcome::Failed));
        assert_eq!(
            last(&t),
            (LineKind::Error, "/pipe: not a regular file".to_owned())
        );
        assert!(!area.join("new").exists());
    }
}
