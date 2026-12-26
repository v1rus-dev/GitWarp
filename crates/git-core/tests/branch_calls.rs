//! Calls behind the worktree workspace and the History branch filter:
//! changed entries, head summaries, main line, branch log, tracking worktree.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{Git, GitChoice, Oid, Repo};

fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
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
        .output()
        .expect("git is installed")
}

fn git(dir: &Path, args: &[&str]) {
    let out = run(dir, args);
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn rev(dir: &Path, name: &str) -> Oid {
    let out = run(dir, &["rev-parse", name]);
    Oid::from_hex(String::from_utf8_lossy(&out.stdout).trim()).unwrap()
}

fn open(path: &Path) -> Repo {
    Repo::open(Arc::new(Git::resolve(GitChoice::System).unwrap().git), path).unwrap()
}

fn commit(dir: &Path, msg: &str) {
    git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
}

fn write_commit(dir: &Path, file: &str, text: &str, msg: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
}

fn new_repo() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "-q"]);
    tmp
}

#[test]
fn changed_entries_carry_a_status_letter() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "mod.txt", "1\n", "a");
    write_commit(d, "del.txt", "x\n", "b");
    write_commit(d, "old.txt", "some longer content\nfor rename\n", "c");
    std::fs::write(d.join("mod.txt"), "2\n").unwrap();
    std::fs::write(d.join("add.txt"), "new\n").unwrap();
    git(d, &["add", "add.txt"]);
    git(d, &["rm", "-q", "del.txt"]);
    git(d, &["mv", "old.txt", "new.txt"]);
    std::fs::write(d.join("untracked.txt"), "u\n").unwrap();

    let entries = open(d).changed_entries().unwrap();
    let got: Vec<(&str, char)> = entries
        .iter()
        .map(|e| (e.path.as_str(), e.status))
        .collect();
    assert_eq!(
        got,
        [
            ("add.txt", 'A'),
            ("del.txt", 'D'),
            ("mod.txt", 'M'),
            ("new.txt", 'R'),
            ("untracked.txt", '?'),
        ]
    );
    // The thin wrapper keeps listing the same paths.
    let paths = open(d).changed_paths().unwrap();
    assert_eq!(paths.len(), 5);
}

#[test]
fn changed_entries_mark_conflicts_with_u() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "f.txt", "base\n", "base");
    git(d, &["checkout", "-q", "-b", "other"]);
    write_commit(d, "f.txt", "other\n", "other");
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "f.txt", "main\n", "main");
    assert!(!run(d, &["merge", "other"]).status.success());

    let entries = open(d).changed_entries().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].path.as_str(), entries[0].status),
        ("f.txt", 'U')
    );
}

#[test]
fn head_summaries_batch_skips_unknown_ids() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "first one");
    let a = rev(d, "HEAD");
    commit(d, "second one");
    let b = rev(d, "HEAD");
    commit(d, "third one");
    let c = rev(d, "HEAD");
    let unknown = Oid::from_hex(&"1".repeat(40)).unwrap();

    let repo = open(d);
    let map = repo.head_summaries(&[a, unknown, b, c]).unwrap();
    assert_eq!(map.len(), 3);
    assert_eq!(map[&a], "first one");
    assert_eq!(map[&b], "second one");
    assert_eq!(map[&c], "third one");
    assert!(repo.head_summaries(&[]).unwrap().is_empty());
}

#[test]
fn main_line_follows_origin_head_when_the_local_branch_exists() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "a");
    git(d, &["branch", "develop"]);
    git(
        d,
        &["remote", "add", "origin", "https://example.invalid/r.git"],
    );
    git(d, &["update-ref", "refs/remotes/origin/develop", "HEAD"]);
    git(
        d,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/develop",
        ],
    );
    assert_eq!(open(d).main_line().unwrap().as_deref(), Some("develop"));

    // origin/HEAD pointing at a branch with no local counterpart falls back to main.
    git(d, &["update-ref", "refs/remotes/origin/gone", "HEAD"]);
    git(
        d,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/gone",
        ],
    );
    assert_eq!(open(d).main_line().unwrap().as_deref(), Some("main"));
}

#[test]
fn main_line_falls_back_to_master_then_current_then_none() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "a");
    git(d, &["branch", "-m", "master"]);
    assert_eq!(open(d).main_line().unwrap().as_deref(), Some("master"));

    git(d, &["branch", "-m", "trunk"]);
    assert_eq!(open(d).main_line().unwrap().as_deref(), Some("trunk"));

    git(d, &["checkout", "-q", "--detach"]);
    assert_eq!(open(d).main_line().unwrap(), None);
}

#[test]
fn branch_log_of_a_linear_feature_branch_ends_at_the_fork_point() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "A");
    commit(d, "B");
    let fork = rev(d, "HEAD");
    git(d, &["checkout", "-q", "-b", "feature"]);
    commit(d, "C1");
    commit(d, "C2");
    git(d, &["checkout", "-q", "main"]);
    commit(d, "D");

    let log = open(d).branch_log("feature", Some("main"), 100).unwrap();
    let names: Vec<_> = log.commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(names, ["C2", "C1", "B"]);
    assert_eq!(log.fork_point, Some(fork));
    assert_eq!(log.commits.last().unwrap().id, fork);
    assert_eq!(log.merged_into, None);
    assert!(log.merged_from.is_empty());
}

#[test]
fn branch_log_of_main_has_no_fork_point_and_names_merged_branches() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "A");
    git(d, &["checkout", "-q", "-b", "feat-one"]);
    commit(d, "C1");
    git(d, &["checkout", "-q", "main"]);
    commit(d, "B");
    git(d, &["merge", "-q", "--no-ff", "--no-edit", "feat-one"]);
    git(d, &["checkout", "-q", "-b", "feat-two"]);
    commit(d, "C2");
    let two_tip = rev(d, "HEAD");
    git(d, &["checkout", "-q", "main"]);
    // A custom subject without a branch name falls back to the branch tip, then to the hash.
    git(
        d,
        &["merge", "-q", "--no-ff", "-m", "custom subject", "feat-two"],
    );
    let merge_two = rev(d, "HEAD");
    git(d, &["branch", "-D", "feat-two"]);

    let log = open(d).branch_log("main", Some("main"), 100).unwrap();
    assert_eq!(log.fork_point, None);
    assert_eq!(log.merged_into, None);
    let merges: Vec<_> = log
        .commits
        .iter()
        .filter(|c| c.parents.len() == 2)
        .collect();
    assert_eq!(merges.len(), 2);
    assert_eq!(log.merged_from[&merges[0].id], two_tip.short());
    assert_eq!(merges[0].id, merge_two);
    assert_eq!(log.merged_from[&merges[1].id], "feat-one");
    // First-parent only: the side branch commits are not listed.
    assert!(log.commits.iter().all(|c| c.summary != "C1"));
}

#[test]
fn branch_log_names_a_merged_branch_by_its_local_tip_when_the_subject_has_no_name() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "A");
    git(d, &["checkout", "-q", "-b", "topic"]);
    commit(d, "C1");
    git(d, &["checkout", "-q", "main"]);
    commit(d, "B");
    git(
        d,
        &["merge", "-q", "--no-ff", "-m", "custom subject", "topic"],
    );
    let log = open(d).branch_log("main", None, 100).unwrap();
    let merge = log.commits.iter().find(|c| c.parents.len() == 2).unwrap();
    assert_eq!(log.merged_from[&merge.id], "topic");
}

#[test]
fn branch_log_of_a_merged_branch_points_at_the_merge() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "A");
    git(d, &["checkout", "-q", "-b", "feature"]);
    commit(d, "C1");
    git(d, &["checkout", "-q", "main"]);
    commit(d, "B");
    git(d, &["merge", "-q", "--no-ff", "--no-edit", "feature"]);
    let merge = rev(d, "HEAD");
    commit(d, "after");
    let log = open(d).branch_log("feature", Some("main"), 100).unwrap();
    assert_eq!(log.merged_into, Some(merge));
    assert!(log.fork_point.is_some());
}

#[test]
fn branch_log_of_a_missing_branch_is_an_error() {
    let tmp = new_repo();
    commit(tmp.path(), "A");
    assert!(open(tmp.path())
        .branch_log("nope", Some("main"), 10)
        .is_err());
}

#[test]
fn branch_log_works_for_remote_branches_against_the_remote_main() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "A");
    git(
        d,
        &["remote", "add", "origin", "https://example.invalid/r.git"],
    );
    git(d, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let fork = rev(d, "HEAD");
    // The local main moves on; the remote branch must compare against origin/main.
    commit(d, "local only");
    git(d, &["checkout", "-q", "-b", "scratch", "origin/main"]);
    commit(d, "R1");
    git(d, &["update-ref", "refs/remotes/origin/feat", "HEAD"]);
    git(d, &["checkout", "-q", "main"]);
    git(d, &["branch", "-D", "scratch"]);

    let log = open(d)
        .branch_log("origin/feat", Some("main"), 100)
        .unwrap();
    let names: Vec<_> = log.commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(names, ["R1", "A"]);
    assert_eq!(log.fork_point, Some(fork));
}

#[test]
fn add_worktree_tracking_creates_a_tracking_branch() {
    let tmp = new_repo();
    let d = tmp.path();
    commit(d, "A");
    git(
        d,
        &["remote", "add", "origin", "https://example.invalid/r.git"],
    );
    git(d, &["update-ref", "refs/remotes/origin/feat", "HEAD"]);
    let target = tmp.path().join("wt-feat");

    open(d)
        .add_worktree_tracking(&target, "feat", "origin/feat")
        .unwrap();

    assert!(target.join(".git").exists());
    let upstream = run(d, &["rev-parse", "--abbrev-ref", "feat@{upstream}"]);
    assert_eq!(
        String::from_utf8_lossy(&upstream.stdout).trim(),
        "origin/feat"
    );
}

#[test]
fn branch_merged_is_true_when_only_the_remote_main_has_the_merge() {
    let up = new_repo();
    let u = up.path();
    write_commit(u, "a.txt", "a\n", "a");
    let local = tempfile::tempdir().unwrap();
    let l = local.path();
    git(
        l,
        &["clone", "-q", u.to_str().unwrap(), l.to_str().unwrap()],
    );
    git(l, &["checkout", "-q", "-b", "feature"]);
    write_commit(l, "f.txt", "f\n", "f");
    git(l, &["push", "-q", "origin", "feature"]);
    git(u, &["merge", "-q", "--no-ff", "-m", "merge", "feature"]);
    git(l, &["fetch", "-q"]);
    let repo = open(l);
    assert!(repo.branch_merged("feature", "main").unwrap());
}

#[test]
fn branch_merged_is_true_after_a_squash_merge() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["checkout", "-q", "-b", "feature"]);
    write_commit(d, "f1.txt", "1\n", "f1");
    write_commit(d, "f2.txt", "2\n", "f2");
    git(d, &["checkout", "-q", "main"]);
    git(d, &["merge", "-q", "--squash", "feature"]);
    git(d, &["commit", "-q", "-m", "squash"]);
    write_commit(d, "other.txt", "o\n", "other");
    assert!(open(d).branch_merged("feature", "main").unwrap());
}

/// `main` with an unmerged `rel` branch, and a tag `rel` on main's own tip.
fn repo_with_same_named_tag() -> tempfile::TempDir {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["tag", "rel"]);
    git(d, &["checkout", "-q", "-b", "rel"]);
    write_commit(d, "r.txt", "r\n", "on the branch");
    git(d, &["checkout", "-q", "main"]);
    tmp
}

#[test]
fn branch_merged_is_false_when_only_a_same_named_tag_is_merged() {
    let tmp = repo_with_same_named_tag();
    assert!(!open(tmp.path()).branch_merged("rel", "main").unwrap());
}

#[test]
fn branch_log_shows_the_branch_when_a_tag_has_the_same_name() {
    let tmp = repo_with_same_named_tag();
    let d = tmp.path();
    let log = open(d).branch_log("rel", Some("main"), 10).unwrap();
    assert_eq!(log.commits[0].id, rev(d, "refs/heads/rel"));
    assert_eq!(log.fork_point, Some(rev(d, "main")));
}

#[test]
fn branch_log_shows_the_remote_branch_when_a_tag_has_the_same_name() {
    let tmp = repo_with_same_named_tag();
    let d = tmp.path();
    git(d, &["remote", "add", "origin", "unused"]);
    git(
        d,
        &["update-ref", "refs/remotes/origin/rel", "refs/heads/rel"],
    );
    git(d, &["tag", "origin/rel", "main"]);
    let log = open(d).branch_log("origin/rel", Some("main"), 10).unwrap();
    assert_eq!(log.commits[0].id, rev(d, "refs/heads/rel"));
}

/// `feature` and `main` make the same change with different indentation;
/// `feature` in one or two commits.
fn whitespace_only_difference(two_commits: bool) -> tempfile::TempDir {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.py", "if x:\n  a()\n", "a");
    git(d, &["checkout", "-q", "-b", "feature"]);
    if two_commits {
        write_commit(d, "a.py", "if x:\n  a()\n  c()\n", "f1");
    }
    write_commit(d, "a.py", "if x:\n  a()\n  b()\n", "f2");
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "a.py", "if x:\n  a()\n b()\n", "m");
    tmp
}

#[test]
fn branch_merged_is_false_when_one_commit_differs_only_in_whitespace() {
    let tmp = whitespace_only_difference(false);
    assert!(!open(tmp.path()).branch_merged("feature", "main").unwrap());
}

#[test]
fn branch_merged_is_false_when_two_commits_differ_only_in_whitespace() {
    let tmp = whitespace_only_difference(true);
    assert!(!open(tmp.path()).branch_merged("feature", "main").unwrap());
}

#[test]
fn branch_merged_is_false_when_a_merge_commit_holds_its_own_change() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["checkout", "-q", "-b", "feature"]);
    write_commit(d, "f.txt", "f\n", "f");
    git(d, &["checkout", "-q", "-b", "side", "main"]);
    write_commit(d, "s.txt", "s\n", "s");
    git(d, &["checkout", "-q", "feature"]);
    git(d, &["merge", "-q", "--no-commit", "side"]);
    std::fs::write(d.join("only-in-merge.txt"), "x\n").unwrap();
    git(d, &["add", "only-in-merge.txt"]);
    git(d, &["commit", "-q", "-m", "merge side"]);
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "b.txt", "b\n", "b");
    git(d, &["cherry-pick", "side", "feature~1"]);
    assert!(!open(d).branch_merged("feature", "main").unwrap());
}

#[test]
fn branch_merged_sees_submodule_changes_the_config_hides() {
    let tmp = new_repo();
    let d = tmp.path();
    git(d, &["config", "diff.ignoreSubmodules", "all"]);
    write_commit(d, "a.txt", "a\n", "a");
    let first = rev(d, "HEAD");
    git(d, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(d.join("f.txt"), "f\n").unwrap();
    git(d, &["add", "f.txt"]);
    let link = format!("160000,{first},sub");
    git(d, &["update-index", "--add", "--cacheinfo", &link]);
    git(d, &["commit", "-q", "-m", "file and submodule"]);
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "f.txt", "f\n", "file only");
    assert!(!open(d).branch_merged("feature", "main").unwrap());
}

/// The system git behind a script that reports version 2.38.
#[cfg(unix)]
fn open_with_git_2_38(dir: &Path, script: &Path) -> Repo {
    // A shell writes the script: a write handle in this process could leak into
    // a child of a parallel test and make running it fail with ETXTBSY.
    let out = Command::new("sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
        .arg(script)
        .arg(
            "#!/bin/sh\nfor a; do last=$a; done\n\
             if [ \"$last\" = --version ]; then echo 'git version 2.38.0'; exit; fi\n\
             exec git \"$@\"\n",
        )
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let git = Git::resolve(GitChoice::Custom(script.to_owned()))
        .unwrap()
        .git;
    assert_eq!(git.version().to_string(), "2.38.0");
    Repo::open(Arc::new(git), dir).unwrap()
}

#[cfg(unix)]
#[test]
fn branch_merged_does_not_trust_patches_before_git_2_39() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    for (branch, squash) in [("squashed", true), ("rebased", false)] {
        git(d, &["checkout", "-q", "-b", branch, "main"]);
        write_commit(d, &format!("{branch}1.txt"), "1\n", "1");
        write_commit(d, &format!("{branch}2.txt"), "2\n", "2");
        git(d, &["checkout", "-q", "main"]);
        write_commit(d, &format!("{branch}-main.txt"), "m\n", "m");
        if squash {
            git(d, &["merge", "-q", "--squash", branch]);
            git(d, &["commit", "-q", "-m", "squash"]);
        } else {
            let first = format!("{branch}~1");
            git(d, &["cherry-pick", &first, branch]);
        }
    }
    git(d, &["checkout", "-q", "-b", "plain"]);
    write_commit(d, "p.txt", "p\n", "p");
    git(d, &["checkout", "-q", "main"]);
    git(d, &["merge", "-q", "--no-ff", "-m", "merge", "plain"]);

    let bin = tempfile::tempdir().unwrap();
    let old = open_with_git_2_38(d, &bin.path().join("git"));
    assert!(!old.branch_merged("squashed", "main").unwrap());
    assert!(!old.branch_merged("rebased", "main").unwrap());
    assert!(old.branch_merged("plain", "main").unwrap());
}

#[test]
fn branch_merged_is_true_after_a_rebase_merge() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["checkout", "-q", "-b", "feature"]);
    write_commit(d, "f1.txt", "1\n", "f1");
    write_commit(d, "f2.txt", "2\n", "f2");
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "b.txt", "b\n", "b");
    git(d, &["cherry-pick", "feature~1", "feature"]);
    assert!(open(d).branch_merged("feature", "main").unwrap());
}

#[test]
fn branch_merged_is_false_for_an_unmerged_branch() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["checkout", "-q", "-b", "feature"]);
    write_commit(d, "f.txt", "f\n", "f");
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "b.txt", "b\n", "b");
    let repo = open(d);
    assert!(!repo.branch_merged("feature", "main").unwrap());
    assert!(!repo.branch_merged("main", "main").unwrap());
}

#[test]
fn branch_merged_is_true_after_a_plain_or_fast_forward_merge() {
    let tmp = new_repo();
    let d = tmp.path();
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["checkout", "-q", "-b", "ff"]);
    write_commit(d, "ff.txt", "x\n", "ff");
    git(d, &["checkout", "-q", "-b", "feature", "main"]);
    write_commit(d, "f.txt", "f\n", "f");
    git(d, &["checkout", "-q", "main"]);
    write_commit(d, "b.txt", "b\n", "b");
    git(d, &["merge", "-q", "--no-ff", "-m", "merge", "feature"]);
    git(d, &["checkout", "-q", "-b", "ff2", "main"]);
    git(d, &["checkout", "-q", "main"]);
    git(d, &["merge", "-q", "--ff-only", "ff2"]);
    let repo = open(d);
    assert!(repo.branch_merged("feature", "main").unwrap());
    assert!(repo.branch_merged("ff2", "main").unwrap());
    assert!(!repo.branch_merged("ff", "main").unwrap());
}

#[test]
fn branch_merged_squash_detection_ignores_color_config() {
    let tmp = new_repo();
    let d = tmp.path();
    git(d, &["config", "color.diff", "always"]);
    git(d, &["config", "color.ui", "always"]);
    write_commit(d, "a.txt", "a\n", "a");
    git(d, &["checkout", "-q", "-b", "feature"]);
    write_commit(d, "f1.txt", "1\n", "f1");
    write_commit(d, "f2.txt", "2\n", "f2");
    git(d, &["checkout", "-q", "main"]);
    git(d, &["merge", "-q", "--squash", "feature"]);
    git(d, &["commit", "-q", "-m", "squash"]);
    write_commit(d, "other.txt", "o\n", "other");
    assert!(open(d).branch_merged("feature", "main").unwrap());
}
