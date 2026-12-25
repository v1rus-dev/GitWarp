//! `git submodule status` dies at the first gitlink `.gitmodules` does not
//! name; the list must still show the submodules it does name.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{Git, GitChoice, Repo, SubmoduleState};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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
            "protocol.file.allow=always",
        ])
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
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn init(dir: &Path) {
    git(dir, &["init", "-q"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
}

fn add_gitlink(dir: &Path, path: &str) {
    let oid = git(dir, &["rev-parse", "HEAD"]);
    let info = format!("160000,{oid},{path}");
    git(dir, &["update-index", "--add", "--cacheinfo", &info]);
}

/// A superproject with one real submodule at `path`.
fn repo_with_submodule(tmp: &Path, path: &str) -> std::path::PathBuf {
    let lib = tmp.join("lib");
    let parent = tmp.join("parent");
    for dir in [&lib, &parent] {
        std::fs::create_dir(dir).unwrap();
        init(dir);
    }
    git(
        &parent,
        &["submodule", "add", "-q", lib.to_str().unwrap(), path],
    );
    parent
}

fn open(dir: &Path, choice: GitChoice) -> Repo {
    Repo::open(Arc::new(Git::resolve(choice).unwrap().git), dir).unwrap()
}

#[test]
fn a_gitlink_without_a_mapping_does_not_hide_the_others() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = repo_with_submodule(tmp.path(), "vendor/my lib");
    // Glob characters must not pull other paths into the retry; `*` is not a
    // valid name on Windows.
    add_gitlink(&parent, "stray [1]");

    let subs = open(&parent, GitChoice::System).submodules().unwrap();

    assert_eq!(subs.len(), 1, "{subs:?}");
    assert_eq!(subs[0].path, "vendor/my lib");
    assert_eq!(subs[0].state, SubmoduleState::Clean);
}

#[test]
fn gitlinks_without_a_gitmodules_give_an_empty_list() {
    let tmp = tempfile::tempdir().unwrap();
    init(tmp.path());
    add_gitlink(tmp.path(), "stray");

    let subs = open(tmp.path(), GitChoice::System).submodules().unwrap();

    assert!(subs.is_empty(), "{subs:?}");
}

#[test]
fn a_malformed_gitmodules_stays_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = repo_with_submodule(tmp.path(), "vendor/lib");
    std::fs::write(parent.join(".gitmodules"), "[submodule \"broken\n").unwrap();

    assert!(open(&parent, GitChoice::System).submodules().is_err());
}

#[cfg(unix)]
#[test]
fn a_failure_with_every_gitlink_mapped_stays_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = repo_with_submodule(tmp.path(), "vendor/lib");
    let script = tmp.path().join("git");
    let text = "#!/bin/sh\n\
                for a; do\n\
                if [ \"$a\" = submodule ]; then echo 'fake failure' >&2; exit 128; fi\n\
                done\n\
                exec git \"$@\"\n";
    // A shell writes the script: a write handle in this process could leak into
    // a child of a parallel test and make running it fail with ETXTBSY.
    let out = Command::new("sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
        .arg(&script)
        .arg(text)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let err = open(&parent, GitChoice::Custom(script))
        .submodules()
        .unwrap_err();

    assert!(err.to_string().contains("fake failure"), "{err}");
}
