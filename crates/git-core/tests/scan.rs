//! Scan and last-fetch behaviour against real `git worktree add` checkouts.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{find_repositories, linked_worktree_main, Git, GitChoice, Repo, ScanOptions};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git is installed");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn main_repo(root: &Path) -> std::path::PathBuf {
    let main = root.join("main");
    fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q"]);
    fs::write(main.join("f.txt"), "x").unwrap();
    git(&main, &["add", "."]);
    git(&main, &["commit", "-q", "-m", "init"]);
    main
}

fn open(path: &Path) -> Repo {
    let git = Arc::new(Git::resolve(GitChoice::System).unwrap().git);
    Repo::open(git, path).expect("repository opens")
}

#[test]
fn linked_worktree_is_excluded_and_names_its_main_repository() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = main_repo(&root);
    let wt = root.join("wt");
    git(
        &main,
        // Relative to `main`: git on Windows rejects the `\\?\` form that
        // `canonicalize` gives `wt` there.
        &["worktree", "add", "-q", "../wt", "-b", "feat"],
    );

    let found = find_repositories(&root, &ScanOptions::default());
    let paths: Vec<_> = found.repos.iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths, std::slice::from_ref(&main));
    assert_eq!(found.repos[0].branch.as_deref(), Some("main"));

    // Canonical for the comparison: on Windows `main` has the `\\?\` prefix
    // and the path git wrote into the worktree does not.
    let named = linked_worktree_main(&wt).map(|path| path.canonicalize().unwrap());
    assert_eq!(named, Some(main.clone()));
    assert_eq!(linked_worktree_main(&main), None);
}

#[test]
fn last_fetch_time_follows_fetch_head() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let main = main_repo(&root);
    let wt = root.join("wt");
    git(
        &main,
        // Relative to `main`: git on Windows rejects the `\\?\` form that
        // `canonicalize` gives `wt` there.
        &["worktree", "add", "-q", "../wt", "-b", "feat"],
    );

    let repo = open(&main);
    let linked = open(&wt);
    assert!(repo.last_fetch_time().is_none());
    assert!(linked.last_fetch_time().is_none());

    fs::write(main.join(".git/FETCH_HEAD"), "").unwrap();
    assert!(repo.last_fetch_time().is_some());
    assert_eq!(repo.last_fetch_time(), linked.last_fetch_time());
}

#[test]
fn a_cancelled_scan_stops_and_reports_truncated() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["a", "b", "c"] {
        fs::create_dir_all(root.join(name).join(".git")).unwrap();
    }
    let flag = Arc::new(AtomicBool::new(false));
    let options = ScanOptions {
        cancel: Some(flag.clone()),
        ..ScanOptions::default()
    };
    assert_eq!(find_repositories(&root, &options).repos.len(), 3);

    flag.store(true, Ordering::Relaxed);
    let stopped = find_repositories(&root, &options);
    assert!(stopped.repos.is_empty(), "the walk did not start");
    assert!(stopped.truncated, "a cancelled scan is incomplete");
}
