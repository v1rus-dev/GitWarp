//! Child processes that fill a pipe must not hang the call, and git's own
//! message must survive an early exit. A `sh` script stands in for git.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use git_core::{activity, commits_on_day, ConflictKind, Error, Git, GitChoice, Repo};

/// Well over any pipe buffer.
const NOISE: &str = "head -c 204800 /dev/zero | tr '\\0' w";

/// Generous: the machine is shared. It only has to turn a hang into a failure.
const LIMIT: Duration = Duration::from_secs(60);

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository with one commit and its own identity, so that commits do not
/// depend on the developer's configuration.
fn new_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    git(d, &["config", "user.name", "Test"]);
    git(d, &["config", "user.email", "test@example.com"]);
    git(d, &["config", "commit.gpgsign", "false"]);
    git(d, &["commit", "-q", "--allow-empty", "-m", "first"]);
    tmp
}

fn stage_file(dir: &Path) {
    std::fs::write(dir.join("f.txt"), "f\n").unwrap();
    git(dir, &["add", "f.txt"]);
}

fn open(dir: &Path, choice: GitChoice) -> Repo {
    Repo::open(Arc::new(Git::resolve(choice).unwrap().git), dir).unwrap()
}

/// Opens `dir` with a git that runs `body` when `subcommand` is among its
/// arguments, then (unless `body` exits) behaves like the real one.
fn open_with_fake(dir: &Path, bin: &Path, subcommand: &str, body: &str) -> Repo {
    let script = bin.join("git");
    let text = format!(
        "#!/bin/sh\n\
         export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
         for a; do\n\
         if [ \"$a\" = {subcommand} ]; then\n{body}\nbreak\nfi\n\
         done\n\
         exec git \"$@\"\n"
    );
    // A shell writes the script: a write handle in this process could leak into
    // a child of a parallel test and make running it fail with ETXTBSY.
    let out = Command::new("sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
        .arg(&script)
        .arg(text)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    open(dir, GitChoice::Custom(script))
}

/// Runs `call` on its own thread and fails instead of hanging with it.
fn within_limit<T: Send + 'static>(call: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(call());
    });
    receiver
        .recv_timeout(LIMIT)
        .expect("the call hung or panicked")
}

#[test]
fn activity_survives_a_git_that_floods_stderr() {
    let tmp = new_repo();
    let bin = tempfile::tempdir().unwrap();
    let body = format!("{NOISE} >&2");
    let repo = open_with_fake(tmp.path(), bin.path(), "log", &body);

    let got = within_limit(move || activity(&repo, 0, i64::from(i32::MAX), None)).unwrap();
    assert_eq!(got.days.iter().map(|d| d.all).sum::<u32>(), 1);
}

#[test]
fn commits_on_day_survives_a_git_that_floods_stderr() {
    let tmp = new_repo();
    let real = open(tmp.path(), GitChoice::System);
    let day = activity(&real, 0, i64::from(i32::MAX), None).unwrap().days[0].day;
    let bin = tempfile::tempdir().unwrap();
    let body = format!("{NOISE} >&2");
    let repo = open_with_fake(tmp.path(), bin.path(), "log", &body);

    let got = within_limit(move || commits_on_day(&repo, day, None)).unwrap();
    assert_eq!(got.len(), 1);
}

#[test]
fn a_conflict_is_read_from_a_git_that_floods_stderr() {
    let tmp = new_repo();
    let d = tmp.path();
    stage_file(d);
    git(d, &["commit", "-q", "-m", "base"]);
    git(d, &["checkout", "-q", "-b", "other"]);
    std::fs::write(d.join("f.txt"), "theirs\n").unwrap();
    git(d, &["commit", "-q", "-a", "-m", "theirs"]);
    git(d, &["checkout", "-q", "main"]);
    std::fs::write(d.join("f.txt"), "ours\n").unwrap();
    git(d, &["commit", "-q", "-a", "-m", "ours"]);
    let merge = Command::new("git")
        .arg("-C")
        .arg(d)
        .args(["merge", "-q", "other"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert_eq!(merge.status.code(), Some(1), "{merge:?}");
    let bin = tempfile::tempdir().unwrap();
    let body = format!("{NOISE} >&2");
    let repo = open_with_fake(d, bin.path(), "cat-file", &body);

    let got = within_limit(move || repo.conflict("f.txt")).unwrap();
    assert!(matches!(got, ConflictKind::Text(_)), "{got:?}");
}

#[test]
fn commit_survives_a_git_that_writes_before_reading_stdin() {
    let tmp = new_repo();
    stage_file(tmp.path());
    let bin = tempfile::tempdir().unwrap();
    let body = format!("{NOISE} >&2\n{NOISE}");
    let repo = open_with_fake(tmp.path(), bin.path(), "commit", &body);

    let message = "m".repeat(200 * 1024);
    within_limit(move || repo.commit(&message, false)).unwrap();
}

#[test]
fn commit_reports_gits_message_when_git_exits_without_reading() {
    let tmp = new_repo();
    stage_file(tmp.path());
    let bin = tempfile::tempdir().unwrap();
    let body = "echo 'fatal: the fake git refuses' >&2\nexit 1";
    let repo = open_with_fake(tmp.path(), bin.path(), "commit", body);

    let message = "m".repeat(1024 * 1024);
    let error = within_limit(move || repo.commit(&message, false)).unwrap_err();
    match error {
        Error::Git {
            command, stderr, ..
        } => {
            assert_eq!(command, "commit");
            assert!(stderr.contains("the fake git refuses"), "{stderr}");
        }
        other => panic!("expected git's error, got {other}"),
    }
}
