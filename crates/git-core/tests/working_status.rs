//! The full working-tree status: what each side of the index reports, and how
//! many git processes it takes to read it.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{ChangeKind, Git, GitChoice, HeadCommit, Repo, WorkingFile, WorkingStatus};

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = command(dir, args).output().expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

/// A repository without commits. Its own config overrides what the developer's
/// could change in the answers.
fn unborn_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
        ("core.excludesFile", "/dev/null"),
        ("core.symlinks", "true"),
        ("diff.renames", "true"),
    ] {
        git(d, &["config", key, value]);
    }
    tmp
}

fn write(dir: &Path, path: &str, content: &[u8]) {
    let full = dir.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn open(dir: &Path, choice: GitChoice) -> Repo {
    Repo::open(Arc::new(Git::resolve(choice).unwrap().git), dir).unwrap()
}

fn status(dir: &Path) -> WorkingStatus {
    open(dir, GitChoice::System).working_status().unwrap()
}

fn file(kind: ChangeKind, path: &str, added: usize, deleted: usize) -> WorkingFile {
    WorkingFile {
        kind,
        old_path: None,
        path: path.to_owned(),
        added,
        deleted,
        binary: false,
        untracked: false,
    }
}

fn renamed(old: &str, path: &str, added: usize, deleted: usize) -> WorkingFile {
    WorkingFile {
        old_path: Some(old.to_owned()),
        ..file(ChangeKind::Renamed, path, added, deleted)
    }
}

fn binary(kind: ChangeKind, path: &str) -> WorkingFile {
    WorkingFile {
        binary: true,
        ..file(kind, path, 0, 0)
    }
}

fn untracked(path: &str, added: usize) -> WorkingFile {
    WorkingFile {
        untracked: true,
        ..file(ChangeKind::Added, path, added, 0)
    }
}

fn assert_head(dir: &Path, head: Option<HeadCommit>, summary: &str, message: &str) {
    let head = head.expect("HEAD has a commit");
    assert_eq!(head.id.to_string(), git(dir, &["rev-parse", "HEAD"]));
    assert_eq!(head.short, git(dir, &["rev-parse", "--short", "HEAD"]));
    assert_eq!(head.summary, summary);
    assert_eq!(head.message, message);
}

const TEN_LINES: &[u8] = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";

#[test]
fn renames_copies_and_binary_files_are_reported_on_their_side() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "old name.txt", TEN_LINES);
    write(d, "source.txt", b"a\nb\nc\n");
    write(d, "staged.bin", b"\0one");
    write(d, "unstaged.bin", b"\0one");
    write(d, "gone.txt", b"x\ny\n");
    commit_all(d, "base\n\nwith a body");

    std::fs::create_dir(d.join("dir")).unwrap();
    git(d, &["mv", "old name.txt", "dir/new name.txt"]);
    write(d, "dir/new name.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n9\nten\n");
    write(d, "copy.txt", b"a\nb\nc\n");
    write(d, "staged.bin", b"\0two");
    git(d, &["add", "-A"]);
    write(d, "unstaged.bin", b"\0two");
    std::fs::remove_file(d.join("gone.txt")).unwrap();

    let got = status(d);
    assert_eq!(
        got.staged,
        [
            file(ChangeKind::Added, "copy.txt", 3, 0),
            renamed("old name.txt", "dir/new name.txt", 1, 1),
            binary(ChangeKind::Modified, "staged.bin"),
        ]
    );
    assert_eq!(
        got.unstaged,
        [
            file(ChangeKind::Deleted, "gone.txt", 0, 2),
            binary(ChangeKind::Modified, "unstaged.bin"),
        ]
    );
    assert_eq!(got.conflicted, []);
    assert_eq!(got.branch.as_deref(), Some("main"));
    assert_head(d, got.head, "base", "base\n\nwith a body");
}

#[cfg(unix)]
#[test]
fn a_file_replaced_by_a_symlink_is_a_type_change() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "staged", b"a\nb\n");
    write(d, "unstaged", b"a\nb\n");
    commit_all(d, "base");

    for name in ["staged", "unstaged"] {
        std::fs::remove_file(d.join(name)).unwrap();
        std::os::unix::fs::symlink("target", d.join(name)).unwrap();
    }
    git(d, &["add", "staged"]);

    let got = status(d);
    assert_eq!(got.staged, [file(ChangeKind::TypeChanged, "staged", 1, 2)]);
    assert_eq!(
        got.unstaged,
        [file(ChangeKind::TypeChanged, "unstaged", 1, 2)]
    );
    assert_eq!(got.conflicted, []);
    assert_eq!(got.branch.as_deref(), Some("main"));
    assert_head(d, got.head, "base", "base");
}

#[test]
fn a_merge_conflict_is_listed_only_as_conflicted() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "both.txt", b"base\n");
    commit_all(d, "base");
    git(d, &["checkout", "-q", "-b", "other"]);
    write(d, "both.txt", b"theirs\n");
    write(d, "added both.txt", b"theirs\n");
    write(d, "clean.txt", b"clean\n");
    commit_all(d, "theirs");
    git(d, &["checkout", "-q", "main"]);
    write(d, "both.txt", b"ours\n");
    write(d, "added both.txt", b"ours\n");
    commit_all(d, "ours");
    let merge = command(d, &["merge", "-q", "other"]).output().unwrap();
    assert!(!merge.status.success(), "{merge:?}");

    let got = status(d);
    assert_eq!(got.staged, [file(ChangeKind::Added, "clean.txt", 1, 0)]);
    assert_eq!(got.unstaged, []);
    assert_eq!(
        got.conflicted,
        [
            file(ChangeKind::Other('U'), "added both.txt", 0, 0),
            file(ChangeKind::Other('U'), "both.txt", 0, 0),
        ]
    );
    assert_eq!(got.branch.as_deref(), Some("main"));
    assert_head(d, got.head, "ours", "ours");
}

#[test]
fn untracked_files_are_listed_with_their_lines() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "tracked.txt", b"a\n");
    commit_all(d, "base");
    write(d, "tracked.txt", b"a\nb\n");
    write(d, "plain.txt", b"one\ntwo");
    write(d, "sub/inner.txt", b"one\n");
    write(d, "with space é файл.txt", b"one\n");

    let got = status(d);
    assert_eq!(got.staged, []);
    assert_eq!(
        got.unstaged,
        [
            untracked("plain.txt", 2),
            untracked("sub/inner.txt", 1),
            file(ChangeKind::Modified, "tracked.txt", 1, 0),
            untracked("with space é файл.txt", 1),
        ]
    );
    assert_eq!(got.conflicted, []);
}

#[test]
fn an_unborn_branch_has_staged_and_untracked_files_and_no_head() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "staged.txt", b"a\nb\n");
    git(d, &["add", "staged.txt"]);
    write(d, "new.txt", b"a\n");

    let got = status(d);
    assert_eq!(got.staged, [file(ChangeKind::Added, "staged.txt", 2, 0)]);
    assert_eq!(got.unstaged, [untracked("new.txt", 1)]);
    assert_eq!(got.conflicted, []);
    assert_eq!(got.branch.as_deref(), Some("main"));
    assert_eq!(got.head, None);
}

#[test]
fn a_file_with_only_a_new_mtime_is_not_listed() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "touched.txt", b"a\n");
    commit_all(d, "base");
    let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options()
        .write(true)
        .open(d.join("touched.txt"))
        .unwrap()
        .set_modified(earlier)
        .unwrap();

    let got = status(d);
    assert_eq!(got.staged, []);
    assert_eq!(got.unstaged, []);
    assert_eq!(got.conflicted, []);
}

#[test]
fn head_commit_is_none_when_the_branch_is_unborn() {
    let tmp = unborn_repo();

    let head = open(tmp.path(), GitChoice::System).head_commit().unwrap();

    assert_eq!(head, None);
}

#[test]
fn head_commit_is_an_error_when_the_commit_of_head_cannot_be_read() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "a.txt", b"a\n");
    commit_all(d, "base");
    let repo = open(d, GitChoice::System);
    let id = git(d, &["rev-parse", "HEAD"]);
    let (folder, name) = id.split_at(2);
    std::fs::remove_file(d.join(".git/objects").join(folder).join(name)).unwrap();

    let error = repo.head_commit().unwrap_err();

    match error {
        git_core::Error::Git { stderr, .. } => assert!(!stderr.is_empty()),
        other => panic!("expected git's error, got {other}"),
    }
}

#[cfg(unix)]
mod processes {
    use std::path::PathBuf;

    use super::*;

    /// Opens `dir` with a git that appends one line to `log` for every run.
    fn open_counted(dir: &Path, bin: &Path) -> (Repo, PathBuf) {
        let script = bin.join("git");
        let log = bin.join("runs.log");
        let text = format!(
            "#!/bin/sh\n\
             export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
             echo \"$*\" >> '{}'\n\
             exec git \"$@\"\n",
            log.display()
        );
        // A shell writes the script: a write handle in this process could leak
        // into a child of a parallel test and make running it fail with ETXTBSY.
        let out = Command::new("sh")
            .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
            .arg(&script)
            .arg(text)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let repo = open(dir, GitChoice::Custom(script));
        std::fs::write(&log, "").unwrap();
        (repo, log)
    }

    fn runs_of_status(dir: &Path) -> Vec<String> {
        let bin = tempfile::tempdir().unwrap();
        let (repo, log) = open_counted(dir, bin.path());
        repo.working_status().unwrap();
        std::fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn status_starts_four_processes_when_there_is_a_commit() {
        let tmp = unborn_repo();
        let d = tmp.path();
        write(d, "a.txt", b"a\n");
        commit_all(d, "base");
        write(d, "a.txt", b"b\n");
        git(d, &["add", "a.txt"]);
        write(d, "a.txt", b"c\n");
        write(d, "new.txt", b"new\n");

        let runs = runs_of_status(d);

        assert_eq!(runs.len(), 4, "{runs:#?}");
    }

    #[test]
    fn status_does_not_run_log_when_the_branch_is_unborn() {
        let tmp = unborn_repo();
        write(tmp.path(), "new.txt", b"new\n");

        let runs = runs_of_status(tmp.path());

        assert_eq!(runs.len(), 3, "{runs:#?}");
    }
}
