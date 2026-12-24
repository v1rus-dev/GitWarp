//! Results do not depend on the user's git config, nor on a tag that shares a
//! branch's name.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{FileDiff, Git, GitChoice, Head, Repo};

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git is installed");
    assert!(status.success(), "git {args:?} failed");
}

fn write(dir: &Path, file: &str, content: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// One commit on `main`; `a/f.txt` lives in a folder named like a diff prefix
/// and has a blank line next to where the tests change it.
fn repo() -> (tempfile::TempDir, Repo) {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("tag.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(d, &["config", key, value]);
    }
    write(d, "a/f.txt", "one\n\ntwo\n\nthree\n");
    git(d, &["add", "-A"]);
    git(d, &["commit", "-q", "-m", "Привет\n\nтело сообщения"]);
    let git = Arc::new(Git::resolve(GitChoice::System).unwrap().git);
    let repo = Repo::open(git, d).unwrap();
    (tmp, repo)
}

#[derive(Debug, PartialEq)]
struct Seen {
    message: String,
    committed: FileDiff,
    staged: FileDiff,
    unstaged: FileDiff,
    untracked: FileDiff,
}

fn seen(repo: &Repo) -> Seen {
    let head = repo.head_commit().unwrap().unwrap();
    Seen {
        message: head.message,
        committed: repo.file_diff(head.id, "a/f.txt", None).unwrap(),
        staged: repo.staged_diff("a/f.txt", None).unwrap(),
        unstaged: repo.unstaged_diff("a/f.txt", None).unwrap(),
        untracked: repo.untracked_diff("a/new.txt").unwrap(),
    }
}

#[test]
fn user_config_does_not_change_results() {
    let (tmp, repo) = repo();
    let d = tmp.path();
    write(d, "a/f.txt", "one\n\nTWO\n\nthree\n");
    git(d, &["add", "-A"]);
    write(d, "a/f.txt", "one\n\nTWO\n\nTHREE\n");
    write(d, "a/new.txt", "new\n\nfile\n");
    let plain = seen(&repo);
    assert_eq!(plain.staged.path, "a/f.txt");

    for settings in [
        &[("i18n.logOutputEncoding", "cp1251")][..],
        &[("diff.suppressBlankEmpty", "true")],
        &[("diff.mnemonicPrefix", "true")],
        &[("diff.noprefix", "true")],
        &[("diff.srcPrefix", "x/"), ("diff.dstPrefix", "y/")],
    ] {
        for (key, value) in settings {
            git(d, &["config", key, value]);
        }
        assert_eq!(seen(&repo), plain, "{settings:?}");
        for (key, _) in settings {
            git(d, &["config", "--unset", key]);
        }
    }
}

#[test]
fn a_submodule_log_setting_does_not_hide_the_change() {
    let (tmp, repo) = repo();
    let d = tmp.path();
    let head = repo.head_commit().unwrap().unwrap().id;
    // A submodule entry without a checkout is enough for `git diff --cached`.
    let entry = format!("160000,{head},sub");
    git(d, &["update-index", "--add", "--cacheinfo", &entry]);
    let plain = repo.staged_diff("sub", None).unwrap();
    assert!(!plain.hunks.is_empty(), "{plain:?}");

    git(d, &["config", "diff.submodule", "log"]);

    assert_eq!(repo.staged_diff("sub", None).unwrap(), plain);
}

#[test]
fn a_tag_with_the_branch_name_does_not_rename_head() {
    let (tmp, repo) = repo();
    git(tmp.path(), &["switch", "-q", "-c", "rel"]);
    git(tmp.path(), &["tag", "rel"]);
    let Head::Branch { name, .. } = repo.head().unwrap() else {
        panic!("HEAD is on a branch");
    };
    assert_eq!(name, "rel");
}

#[test]
fn a_tag_named_like_a_remote_branch_keeps_the_upstream_names() {
    let (tmp, repo) = repo();
    let d = tmp.path();
    git(d, &["config", "remote.origin.url", "../nowhere"]);
    git(
        d,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    git(d, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(
        d,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(d, &["config", "branch.main.remote", "origin"]);
    git(d, &["config", "branch.main.merge", "refs/heads/main"]);
    git(d, &["tag", "origin/main"]);

    assert_eq!(
        repo.remote_default_branch("origin").unwrap().as_deref(),
        Some("main")
    );
    let refs = repo.refs().unwrap();
    let main = refs.iter().find(|r| r.full_name == "refs/heads/main");
    assert_eq!(main.unwrap().upstream.as_deref(), Some("origin/main"));
}
