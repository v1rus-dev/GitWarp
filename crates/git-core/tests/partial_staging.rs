//! Staging hunks and lines puts exactly the bytes into the index that
//! `git add` would store for them.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{Error, FileDiff, Git, GitChoice, HunkPick, Repo, WorkingFile};

/// Runs git in `dir` and returns its raw stdout, failing on a non-zero exit.
fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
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
    out.stdout
}

/// A repository whose line-ending settings do not depend on the machine.
fn repo_with(autocrlf: &str) -> (tempfile::TempDir, Repo) {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q"]);
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", autocrlf),
        ("core.eol", "native"),
        ("core.safecrlf", "false"),
        ("core.attributesFile", ""),
    ] {
        git(d, &["config", key, value]);
    }
    let git = Arc::new(Git::resolve(GitChoice::System).unwrap().git);
    let repo = Repo::open(git, d).unwrap();
    (tmp, repo)
}

fn write(dir: &Path, file: &str, content: impl AsRef<[u8]>) {
    std::fs::write(dir.join(file), content).unwrap();
}

fn commit_all(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "one"]);
}

/// The content of `path` in the index.
fn indexed(dir: &Path, path: &str) -> Vec<u8> {
    git(dir, &["cat-file", "blob", &format!(":{path}")])
}

/// `path` in the unstaged list, with the diff the app would show.
fn unstaged(repo: &Repo, path: &str) -> (WorkingFile, FileDiff) {
    let status = repo.working_status().unwrap();
    let file = status.unstaged.into_iter().find(|f| f.path == path);
    let file = file.expect("the file has unstaged changes");
    let diff = if file.untracked {
        repo.untracked_diff(path).unwrap()
    } else {
        repo.unstaged_diff(path, None).unwrap()
    };
    (file, diff)
}

/// Picks the changed lines of the first hunk whose text is in `texts`.
fn pick(diff: &FileDiff, texts: &[&str]) -> [HunkPick; 1] {
    let lines = diff.hunks[0].lines.iter().enumerate();
    let picked = lines
        .filter(|(_, line)| texts.contains(&line.text.as_str()))
        .map(|(index, _)| index)
        .collect();
    [HunkPick::lines(0, picked)]
}

fn assert_no_cr(diff: &FileDiff) {
    let mut lines = diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    assert!(lines.all(|line| !line.text.contains('\r')), "{diff:?}");
}

#[test]
fn a_tracked_crlf_file_keeps_its_line_endings_without_conversion() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "a.txt", "one\r\ntwo\r\nthree\r\n");
    commit_all(d);
    write(d, "a.txt", "one\r\nTWO\r\nthree\r\nfour\r\n");

    let (file, diff) = unstaged(&repo, "a.txt");
    assert_no_cr(&diff);
    repo.stage_selection(&file, &diff, &pick(&diff, &["two", "TWO"]))
        .unwrap();
    assert_eq!(indexed(d, "a.txt"), b"one\r\nTWO\r\nthree\r\n");

    // And back again.
    let staged = repo.working_status().unwrap().staged[0].clone();
    let diff = repo.staged_diff("a.txt", None).unwrap();
    repo.unstage_selection(&staged, &diff, &[HunkPick::whole(0)])
        .unwrap();
    assert_eq!(indexed(d, "a.txt"), b"one\r\ntwo\r\nthree\r\n");
}

#[test]
fn a_change_of_line_endings_alone_can_be_staged() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "a.txt", "one\ntwo\n");
    commit_all(d);
    write(d, "a.txt", "one\r\ntwo\n");

    let (file, diff) = unstaged(&repo, "a.txt");
    repo.stage_selection(&file, &diff, &[HunkPick::whole(0)])
        .unwrap();
    assert_eq!(indexed(d, "a.txt"), b"one\r\ntwo\n");
}

#[test]
fn an_untracked_crlf_file_keeps_its_line_endings_without_conversion() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    // The last line ends with a bare carriage return.
    write(d, "new.txt", "one\r\ntwo\r\nthree\r");

    let (file, diff) = unstaged(&repo, "new.txt");
    assert_no_cr(&diff);
    repo.stage_selection(&file, &diff, &pick(&diff, &["one", "three"]))
        .unwrap();
    assert_eq!(indexed(d, "new.txt"), b"one\r\nthree\r");
}

#[test]
fn autocrlf_stores_lf_for_tracked_and_untracked_files() {
    let (tmp, repo) = repo_with("true");
    let d = tmp.path();
    write(d, "a.txt", "one\r\ntwo\r\n");
    commit_all(d);
    write(d, "a.txt", "one\r\ntwo\r\nthree\r\nfour\r\n");
    write(d, "new.txt", "one\r\ntwo\r\nthree\r\n");

    let (file, diff) = unstaged(&repo, "a.txt");
    assert_no_cr(&diff);
    repo.stage_selection(&file, &diff, &pick(&diff, &["three"]))
        .unwrap();
    assert_eq!(indexed(d, "a.txt"), b"one\ntwo\nthree\n");

    let (file, diff) = unstaged(&repo, "new.txt");
    assert_no_cr(&diff);
    repo.stage_selection(&file, &diff, &pick(&diff, &["one", "three"]))
        .unwrap();
    assert_eq!(indexed(d, "new.txt"), b"one\nthree\n");
}

#[test]
fn a_text_attribute_stores_lf_for_tracked_and_untracked_files() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, ".gitattributes", "* text=auto\n");
    write(d, "a.txt", "one\r\n");
    commit_all(d);
    write(d, "a.txt", "one\r\ntwo\r\nthree\r\n");
    write(d, "new.txt", "one\r\ntwo\r\n");

    let (file, diff) = unstaged(&repo, "a.txt");
    repo.stage_selection(&file, &diff, &pick(&diff, &["two"]))
        .unwrap();
    assert_eq!(indexed(d, "a.txt"), b"one\ntwo\n");

    let (file, diff) = unstaged(&repo, "new.txt");
    repo.stage_selection(&file, &diff, &pick(&diff, &["two"]))
        .unwrap();
    assert_eq!(indexed(d, "new.txt"), b"two\n");
}

#[test]
fn content_that_is_not_utf8_is_refused_and_the_index_stays() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "a.txt", b"one\ncaf\xe9\n");
    commit_all(d);
    write(d, "a.txt", b"one\nth\xe9\n");
    write(d, "new.txt", b"caf\xe9\n");
    let before = git(d, &["ls-files", "--stage"]);

    for path in ["a.txt", "new.txt"] {
        let (file, diff) = unstaged(&repo, path);
        let result = repo.stage_selection(&file, &diff, &[HunkPick::whole(0)]);
        assert!(
            matches!(&result, Err(Error::InexactDiff { path: p }) if p == path),
            "{result:?}"
        );
    }
    assert_eq!(git(d, &["ls-files", "--stage"]), before);

    git(d, &["add", "a.txt"]);
    let before = git(d, &["ls-files", "--stage"]);
    let staged = repo.working_status().unwrap().staged[0].clone();
    let diff = repo.staged_diff("a.txt", None).unwrap();
    let result = repo.unstage_selection(&staged, &diff, &[HunkPick::whole(0)]);
    assert!(
        matches!(result, Err(Error::InexactDiff { .. })),
        "{result:?}"
    );
    assert_eq!(git(d, &["ls-files", "--stage"]), before);
}

#[test]
fn reading_an_untracked_file_leaves_the_index_and_git_dir_clean() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "a.txt", "one\n");
    commit_all(d);
    write(d, "new [1].txt", "one\n");
    let index = std::fs::read(d.join(".git/index")).unwrap();

    let diff = repo.untracked_diff("new [1].txt").unwrap();
    assert_eq!(diff.path, "new [1].txt");
    assert_eq!(diff.hunks[0].header, "@@ -0,0 +1,1 @@");
    assert!(!diff.lossy);
    assert_eq!(std::fs::read(d.join(".git/index")).unwrap(), index);
    let left = std::fs::read_dir(d.join(".git")).unwrap();
    let left = left.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    assert_eq!(left.filter(|name| name.contains("gitwarp")).count(), 0);
}

#[test]
fn a_long_untracked_file_is_still_shown() {
    let (tmp, repo) = repo_with("false");
    // More lines than a tracked file's diff may have.
    write(tmp.path(), "new.txt", "x\n".repeat(30_000));
    let diff = repo.untracked_diff("new.txt").unwrap();
    assert_eq!(diff.hunks[0].lines.len(), 30_000);
    assert_eq!(diff.hunks[0].lines[29_999].new_line, Some(30_000));
}

/// A filter whose output is not text cannot be shown as lines: the raw file is
/// shown, and staging a part of it is refused.
#[cfg(unix)]
#[test]
fn an_untracked_file_with_a_binary_filter_is_shown_raw_and_refused() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    git(d, &["config", "filter.nul.clean", "tr a '\\000'"]);
    write(d, ".gitattributes", "*.txt filter=nul\n");
    write(d, "new.txt", "banana\n");

    let (file, diff) = unstaged(&repo, "new.txt");
    assert!(!diff.binary);
    assert_eq!(diff.hunks[0].lines[0].text, "banana");
    let result = repo.stage_selection(&file, &diff, &[HunkPick::whole(0)]);
    assert!(
        matches!(result, Err(Error::InexactDiff { .. })),
        "{result:?}"
    );
    assert!(git(d, &["ls-files"]).is_empty());
}

#[cfg(unix)]
#[test]
fn a_partly_staged_new_file_gets_the_mode_git_add_gives_it() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "run.sh", "#!/bin/sh\necho\n");
    std::fs::set_permissions(d.join("run.sh"), PermissionsExt::from_mode(0o755)).unwrap();
    symlink("run.sh", d.join("link")).unwrap();

    for path in ["run.sh", "link"] {
        let (file, diff) = unstaged(&repo, path);
        repo.stage_selection(&file, &diff, &[HunkPick::whole(0)])
            .unwrap();
    }
    let staged = String::from_utf8(git(d, &["ls-files", "--stage"])).unwrap();
    let modes: Vec<&str> = staged.lines().map(|line| &line[..6]).collect();
    assert_eq!(modes, ["120000", "100755"]);
    assert_eq!(indexed(d, "link"), b"run.sh");
}
