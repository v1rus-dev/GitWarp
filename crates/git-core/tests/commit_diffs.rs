//! A commit's changed files and per-file diffs against its first parent, and
//! how many git processes it takes to read them.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{
    ChangeKind, ChangedFile, DiffLine, FileDiff, Git, GitChoice, Hunk, LineKind, Oid, Repo,
};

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
    std::fs::write(dir.join(path), content).unwrap();
}

/// Commits everything and returns the new commit.
fn commit_all(dir: &Path, message: &str) -> Oid {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    head(dir)
}

fn head(dir: &Path) -> Oid {
    Oid::from_hex(&git(dir, &["rev-parse", "HEAD"])).unwrap()
}

fn open(dir: &Path, choice: GitChoice) -> Repo {
    Repo::open(Arc::new(Git::resolve(choice).unwrap().git), dir).unwrap()
}

fn changed(kind: ChangeKind, path: &str, added: usize, deleted: usize) -> ChangedFile {
    ChangedFile {
        kind,
        old_path: None,
        path: path.to_owned(),
        added,
        deleted,
        binary: false,
    }
}

fn context(old: u32, new: u32, text: &str) -> DiffLine {
    line(LineKind::Context, Some(old), Some(new), text)
}

fn added(new: u32, text: &str) -> DiffLine {
    line(LineKind::Added, None, Some(new), text)
}

fn removed(old: u32, text: &str) -> DiffLine {
    line(LineKind::Removed, Some(old), None, text)
}

fn line(kind: LineKind, old_line: Option<u32>, new_line: Option<u32>, text: &str) -> DiffLine {
    DiffLine {
        kind,
        old_line,
        new_line,
        text: text.to_owned(),
        cr: false,
        no_newline: false,
    }
}

fn hunk(header: &str, old: (u32, u32), new: (u32, u32), lines: Vec<DiffLine>) -> Hunk {
    Hunk {
        header: header.to_owned(),
        old_start: old.0,
        old_count: old.1,
        new_start: new.0,
        new_count: new.1,
        lines,
    }
}

fn new_file(path: &str, header: &str, lines: Vec<DiffLine>) -> FileDiff {
    let count = u32::try_from(lines.len()).unwrap();
    FileDiff {
        path: path.to_owned(),
        new_file_mode: Some("100644".to_owned()),
        hunks: vec![hunk(header, (0, 0), (1, count), lines)],
        ..FileDiff::default()
    }
}

#[test]
fn a_root_commit_adds_every_file() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "a.txt", b"one\ntwo\n");
    write(d, "b.txt", b"b\n");
    let root = commit_all(d, "root");
    let repo = open(d, GitChoice::System);

    assert_eq!(
        repo.commit_changes(root).unwrap(),
        [
            changed(ChangeKind::Added, "a.txt", 2, 0),
            changed(ChangeKind::Added, "b.txt", 1, 0),
        ]
    );
    assert_eq!(
        repo.file_diff(root, "a.txt", None).unwrap(),
        new_file(
            "a.txt",
            "@@ -0,0 +1,2 @@",
            vec![added(1, "one"), added(2, "two")]
        )
    );
}

#[test]
fn a_merge_is_compared_with_its_first_parent() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "base.txt", b"base\n");
    commit_all(d, "base");
    git(d, &["checkout", "-q", "-b", "other"]);
    write(d, "theirs.txt", b"theirs\n");
    commit_all(d, "theirs");
    git(d, &["checkout", "-q", "main"]);
    write(d, "ours.txt", b"ours\n");
    commit_all(d, "ours");
    git(d, &["merge", "-q", "--no-ff", "-m", "merge", "other"]);
    let merge = head(d);
    let repo = open(d, GitChoice::System);

    assert_eq!(
        repo.commit_changes(merge).unwrap(),
        [changed(ChangeKind::Added, "theirs.txt", 1, 0)]
    );
    assert_eq!(
        repo.file_diff(merge, "theirs.txt", None).unwrap(),
        new_file("theirs.txt", "@@ -0,0 +1 @@", vec![added(1, "theirs")])
    );
    // Only the second parent lacks this file.
    assert_eq!(
        repo.file_diff(merge, "ours.txt", None).unwrap(),
        FileDiff::default()
    );
}

#[test]
fn a_rename_with_an_edit_keeps_both_paths() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "old.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n");
    commit_all(d, "base");
    git(d, &["mv", "old.txt", "new.txt"]);
    write(d, "new.txt", b"1\n2\n3\n4\n5\n6\n7\n8\n9\nten\n");
    let commit = commit_all(d, "rename");
    let repo = open(d, GitChoice::System);

    assert_eq!(
        repo.commit_changes(commit).unwrap(),
        [ChangedFile {
            old_path: Some("old.txt".to_owned()),
            ..changed(ChangeKind::Renamed, "new.txt", 1, 1)
        }]
    );
    assert_eq!(
        repo.file_diff(commit, "new.txt", Some("old.txt")).unwrap(),
        FileDiff {
            old_path: Some("old.txt".to_owned()),
            path: "new.txt".to_owned(),
            hunks: vec![hunk(
                "@@ -7,4 +7,4 @@",
                (7, 4),
                (7, 4),
                vec![
                    context(7, 7, "7"),
                    context(8, 8, "8"),
                    context(9, 9, "9"),
                    removed(10, "10"),
                    added(10, "ten"),
                ]
            )],
            ..FileDiff::default()
        }
    );
}

#[test]
fn a_new_file_identical_to_an_existing_one_is_an_addition() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "source.txt", b"a\nb\nc\n");
    commit_all(d, "base");
    write(d, "copy.txt", b"a\nb\nc\n");
    let commit = commit_all(d, "copy");
    let repo = open(d, GitChoice::System);

    assert_eq!(
        repo.commit_changes(commit).unwrap(),
        [changed(ChangeKind::Added, "copy.txt", 3, 0)]
    );
    assert_eq!(
        repo.file_diff(commit, "copy.txt", None).unwrap(),
        new_file(
            "copy.txt",
            "@@ -0,0 +1,3 @@",
            vec![added(1, "a"), added(2, "b"), added(3, "c")]
        )
    );
}

#[test]
fn a_binary_file_has_no_counts_and_no_hunks() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "img.bin", b"\0one");
    commit_all(d, "base");
    write(d, "img.bin", b"\0two");
    let commit = commit_all(d, "change");
    let repo = open(d, GitChoice::System);

    assert_eq!(
        repo.commit_changes(commit).unwrap(),
        [ChangedFile {
            binary: true,
            ..changed(ChangeKind::Modified, "img.bin", 0, 0)
        }]
    );
    assert_eq!(
        repo.file_diff(commit, "img.bin", None).unwrap(),
        FileDiff {
            path: "img.bin".to_owned(),
            binary: true,
            ..FileDiff::default()
        }
    );
}

#[cfg(unix)]
#[test]
fn a_file_replaced_by_a_symlink_is_a_type_change() {
    let tmp = unborn_repo();
    let d = tmp.path();
    write(d, "file", b"a\nb\n");
    commit_all(d, "base");
    std::fs::remove_file(d.join("file")).unwrap();
    std::os::unix::fs::symlink("target", d.join("file")).unwrap();
    let commit = commit_all(d, "link");
    let repo = open(d, GitChoice::System);

    assert_eq!(
        repo.commit_changes(commit).unwrap(),
        [changed(ChangeKind::TypeChanged, "file", 1, 2)]
    );
    let target = DiffLine {
        no_newline: true,
        ..added(1, "target")
    };
    assert_eq!(
        repo.file_diff(commit, "file", None).unwrap(),
        FileDiff {
            path: "file".to_owned(),
            new_file_mode: Some("120000".to_owned()),
            deleted_file_mode: Some("100644".to_owned()),
            hunks: vec![
                hunk(
                    "@@ -1,2 +0,0 @@",
                    (1, 2),
                    (0, 0),
                    vec![removed(1, "a"), removed(2, "b")]
                ),
                hunk("@@ -0,0 +1 @@", (0, 0), (1, 1), vec![target]),
            ],
            ..FileDiff::default()
        }
    );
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
        // Drops the `--version` call made while resolving git.
        std::fs::write(&log, "").unwrap();
        (repo, log)
    }

    fn runs(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A commit with a parent, so no shortcut for root commits applies.
    fn second_commit(dir: &Path) -> Oid {
        write(dir, "a.txt", b"a\n");
        commit_all(dir, "base");
        write(dir, "a.txt", b"b\n");
        commit_all(dir, "change")
    }

    #[test]
    fn commit_changes_starts_one_process() {
        let tmp = unborn_repo();
        let commit = second_commit(tmp.path());
        let bin = tempfile::tempdir().unwrap();
        let (repo, log) = open_counted(tmp.path(), bin.path());

        repo.commit_changes(commit).unwrap();

        let runs = runs(&log);
        assert_eq!(runs.len(), 1, "{runs:#?}");
    }

    #[test]
    fn file_diff_starts_one_process() {
        let tmp = unborn_repo();
        let commit = second_commit(tmp.path());
        let bin = tempfile::tempdir().unwrap();
        let (repo, log) = open_counted(tmp.path(), bin.path());

        repo.file_diff(commit, "a.txt", None).unwrap();

        let runs = runs(&log);
        assert_eq!(runs.len(), 1, "{runs:#?}");
    }
}
