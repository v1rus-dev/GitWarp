//! Stage, unstage and discard take any number of paths, and discard says so
//! when git leaves an untracked path in place.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{Error, Git, GitChoice, Repo};

/// Runs git in `dir` and returns its stdout, failing on a non-zero exit.
fn git(dir: &Path, args: &[&str]) -> String {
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
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn new_repo() -> (tempfile::TempDir, Repo) {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git(d, &["config", key, value]);
    }
    let git = Arc::new(Git::resolve(GitChoice::System).unwrap().git);
    let repo = Repo::open(git, d).unwrap();
    (tmp, repo)
}

fn write(dir: &Path, file: &str, content: &str) {
    std::fs::write(dir.join(file), content).unwrap();
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

fn staged(dir: &Path) -> String {
    git(dir, &["diff", "--cached", "--name-only"])
}

/// An untracked repository at `path` with one file that git tracks nowhere
/// else.
fn nested_repo(dir: &Path, path: &str) {
    let nested = dir.join(path);
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    write(&nested, "inner.txt", "inner\n");
}

/// Paths of 200 characters whose total length is over the 2 MB that Linux
/// allows for the arguments of a process.
#[cfg(unix)]
fn many_paths() -> Vec<String> {
    (0..12_000).map(|n| format!("{n:0>200}")).collect()
}

#[cfg(unix)]
#[test]
fn stage_and_unstage_work_when_the_paths_exceed_the_argument_limit() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    let paths = many_paths();
    for path in &paths {
        write(d, path, "");
    }

    repo.stage(&paths).unwrap();
    assert_eq!(git(d, &["ls-files"]).lines().count(), paths.len());
    // No commit yet: the entries are removed from the index.
    repo.unstage(&paths).unwrap();
    assert_eq!(git(d, &["ls-files"]), "");

    git(d, &["commit", "-q", "--allow-empty", "-m", "first"]);
    repo.stage(&paths).unwrap();
    assert_eq!(staged(d).lines().count(), paths.len());
    repo.unstage(&paths).unwrap();
    assert_eq!(staged(d), "");
    assert!(paths.iter().all(|path| d.join(path).exists()));
}

#[cfg(unix)]
#[test]
fn discard_works_when_the_paths_exceed_the_argument_limit() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    let paths = many_paths();
    for path in &paths {
        write(d, path, "");
    }
    write(d, "keep.txt", "keep\n");

    repo.discard(&[], &paths).unwrap();
    assert!(!paths.iter().any(|path| d.join(path).exists()));
    assert_eq!(read(d, "keep.txt"), "keep\n");

    for path in &paths {
        write(d, path, "");
    }
    git(d, &["add", "-A"]);
    git(d, &["commit", "-q", "-m", "first"]);
    for path in &paths {
        write(d, path, "changed\n");
    }
    write(d, "keep.txt", "edited\n");

    repo.discard(&paths, &[]).unwrap();
    assert_eq!(git(d, &["diff", "--name-only"]), "keep.txt\n");
}

#[test]
fn paths_with_glob_characters_match_only_themselves() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    let globbed = ["a[1].txt".to_owned()];
    write(d, "a[1].txt", "x\n");
    write(d, "a1.txt", "y\n");

    // Without a HEAD, `unstage` runs another git command than with one.
    git(d, &["add", "-A"]);
    repo.unstage(&globbed).unwrap();
    assert_eq!(git(d, &["ls-files"]), "a1.txt\n");
    git(d, &["rm", "-q", "--cached", "a1.txt"]);

    repo.stage(&globbed).unwrap();
    assert_eq!(git(d, &["ls-files"]), "a[1].txt\n");
    repo.unstage(&globbed).unwrap();
    repo.discard(&[], &globbed).unwrap();
    assert!(!d.join("a[1].txt").exists());
    assert_eq!(read(d, "a1.txt"), "y\n");
}

#[test]
fn an_empty_list_changes_nothing() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    write(d, "a.txt", "one\n");
    write(d, "b.txt", "one\n");
    git(d, &["add", "-A"]);
    // Both with and without a HEAD.
    repo.unstage(&[]).unwrap();
    assert_eq!(git(d, &["ls-files"]), "a.txt\nb.txt\n");
    git(d, &["commit", "-q", "-m", "first"]);
    write(d, "a.txt", "staged\n");
    git(d, &["add", "a.txt"]);
    write(d, "b.txt", "edited\n");
    write(d, "new.txt", "new\n");
    let before = git(d, &["status", "--porcelain"]);

    repo.stage(&[]).unwrap();
    repo.unstage(&[]).unwrap();
    repo.discard(&[], &[]).unwrap();

    assert_eq!(git(d, &["status", "--porcelain"]), before);
    assert_eq!(read(d, "b.txt"), "edited\n");
}

#[test]
fn discard_names_a_nested_repository_and_removes_the_other_paths() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    nested_repo(d, "sub/nested");
    write(d, "a.txt", "a\n");
    write(d, "z.txt", "z\n");
    // The path as the app gets it from the status.
    let paths: Vec<String> = repo
        .working_status()
        .unwrap()
        .unstaged
        .into_iter()
        .map(|file| file.path)
        .collect();
    assert_eq!(paths, ["a.txt", "sub/nested/", "z.txt"]);

    let error = repo.discard(&[], &paths).unwrap_err();

    assert!(
        matches!(&error, Error::NotRemoved { path, others: 0 } if path == "sub/nested/"),
        "{error:?}"
    );
    assert!(error.to_string().contains("sub/nested/"), "{error}");
    assert_eq!(read(d, "sub/nested/inner.txt"), "inner\n");
    assert!(d.join("sub/nested/.git").exists());
    assert!(!d.join("a.txt").exists());
    assert!(!d.join("z.txt").exists());
}

#[test]
fn discard_counts_the_nested_repositories_it_does_not_name() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    nested_repo(d, "one");
    nested_repo(d, "two");

    let error = repo
        .discard(&[], &["one/".to_owned(), "two/".to_owned()])
        .unwrap_err();

    assert!(
        matches!(&error, Error::NotRemoved { path, others: 1 } if path == "one/"),
        "{error:?}"
    );
}

#[test]
fn discard_keeps_a_file_that_was_added_after_it_was_listed() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    write(d, "a.txt", "a\n");
    git(d, &["add", "a.txt"]);

    repo.discard(&[], &["a.txt".to_owned()]).unwrap();

    assert_eq!(read(d, "a.txt"), "a\n");
    assert_eq!(staged(d), "a.txt\n");
}

#[cfg(unix)]
#[test]
fn discard_removes_a_dangling_symlink() {
    let (tmp, repo) = new_repo();
    let d = tmp.path();
    std::os::unix::fs::symlink("nowhere", d.join("link")).unwrap();

    repo.discard(&[], &["link".to_owned()]).unwrap();

    assert!(std::fs::symlink_metadata(d.join("link")).is_err());
}
