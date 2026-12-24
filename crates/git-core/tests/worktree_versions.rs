//! `worktree list -z` exists from git 2.36 on; the supported floor is 2.31. A
//! `sh` script stands in for git, reports a chosen version and refuses the form
//! of the call that the version does not get.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{Git, GitChoice, Repo};

/// A lock reason git has to quote in newline output.
const REASON: &str = "on a \"usb\" stick\nback\\soon\ttab, café";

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

/// A main work tree, a locked one with a space in its path, and a detached one
/// locked without a reason.
fn repo_with_worktrees() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let main = tmp.path().join("main");
    std::fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "-b", "main"]);
    git(&main, &["config", "user.name", "Test"]);
    git(&main, &["config", "user.email", "test@example.com"]);
    git(&main, &["config", "commit.gpgsign", "false"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
    git(
        &main,
        &["worktree", "add", "-q", "-b", "side", "../with space"],
    );
    git(
        &main,
        &["worktree", "lock", "--reason", REASON, "../with space"],
    );
    git(&main, &["worktree", "add", "-q", "--detach", "../detached"]);
    git(&main, &["worktree", "lock", "../detached"]);
    tmp
}

fn open(dir: &Path, choice: GitChoice) -> Repo {
    Repo::open(Arc::new(Git::resolve(choice).unwrap().git), dir).unwrap()
}

/// Opens `dir` with a git that reports `version` and fails `worktree list`
/// when `-z` is (`with_z`) or is not among its arguments.
fn open_with_fake(dir: &Path, bin: &Path, version: &str, with_z: bool) -> Repo {
    let script = bin.join("git");
    let refused = u8::from(with_z);
    let text = format!(
        "#!/bin/sh\n\
         export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
         list=0 z=0\n\
         for a; do\n\
         case $a in\n\
         --version) echo 'git version {version}'; exit 0 ;;\n\
         list) list=1 ;;\n\
         -z) z=1 ;;\n\
         esac\n\
         done\n\
         if [ $list = 1 ] && [ $z = {refused} ]; then\n\
         echo \"error: wrong -z for git {version}\" >&2\n\
         exit 129\n\
         fi\n\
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

#[test]
fn git_before_2_36_lists_the_same_worktrees() {
    let tmp = repo_with_worktrees();
    let main = tmp.path().join("main");
    let bin = tempfile::tempdir().unwrap();

    let expected = open(&main, GitChoice::System).worktrees().unwrap();
    let old = open_with_fake(&main, bin.path(), "2.35.0", true)
        .worktrees()
        .unwrap();

    assert_eq!(old, expected);
    assert_eq!(old.len(), 3);
    let side = old.iter().find(|w| w.path.ends_with("with space")).unwrap();
    assert_eq!(side.locked.as_deref(), Some(REASON));
}

#[test]
fn git_2_36_is_asked_for_nul_separated_output() {
    let tmp = repo_with_worktrees();
    let main = tmp.path().join("main");
    let bin = tempfile::tempdir().unwrap();

    let list = open_with_fake(&main, bin.path(), "2.36.0", false)
        .worktrees()
        .unwrap();

    assert_eq!(list.len(), 3);
}
