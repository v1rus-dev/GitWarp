//! Staging hunks and lines puts exactly the bytes into the index that
//! `git add` would store for them.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use git_core::{
    DiffOptions, DiffWhitespace, Error, FileDiff, Git, GitChoice, HunkPick, Repo, WorkingFile,
};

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
fn parts_of_a_text_converted_diff_are_not_staged() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, ".gitattributes", "a.txt diff=redact\n");
    write(d, "a.txt", "one\n");
    commit_all(d);
    git(
        d,
        &[
            "config",
            "diff.redact.textconv",
            "sed 's/token=.*/token=***/'",
        ],
    );
    write(d, "a.txt", "one\ntoken=abc\n");

    let (file, diff) = unstaged(&repo, "a.txt");
    // The view keeps showing what the converter prints.
    assert!(diff.hunks[0].lines.iter().any(|l| l.text == "token=***"));
    for picks in [pick(&diff, &["token=***"]), [HunkPick::whole(0)]] {
        let refused = repo.stage_selection(&file, &diff, &picks);
        assert!(
            matches!(refused, Err(Error::InexactDiff { .. })),
            "{refused:?}"
        );
    }
    assert_eq!(indexed(d, "a.txt"), b"one\n");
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

/// Eight equal blocks of seven lines; line `odd` reads `odd` instead.
fn blocks(odd: Option<usize>) -> Vec<String> {
    let mut lines: Vec<String> = (0..56).map(|n| format!("block line {}", n % 7)).collect();
    if let Some(odd) = odd {
        lines[odd] = "odd".to_owned();
    }
    lines
}

/// `lines` with seven more lines after the third one: as long as one block, so
/// a hunk placed without regard to them fits one block away.
fn with_insertion(mut lines: Vec<String>) -> Vec<String> {
    lines.splice(3..3, (0..7).map(|n| format!("inserted {n}")));
    lines
}

fn text(lines: &[String]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// `path` in the staged list, with its diff.
fn staged(repo: &Repo, path: &str, options: DiffOptions) -> (WorkingFile, FileDiff) {
    let status = repo.working_status().unwrap();
    let file = status.staged.into_iter().find(|f| f.path == path);
    let file = file.expect("the file has staged changes");
    let diff = repo.staged_diff_with(path, None, options).unwrap();
    (file, diff)
}

fn context(context: u8) -> DiffOptions {
    DiffOptions {
        context,
        ..DiffOptions::default()
    }
}

/// A repository with `base` committed as `a.txt` and `changed` in the work tree.
fn changed_file(base: &str, changed: &str) -> (tempfile::TempDir, Repo) {
    let (tmp, repo) = repo_with("false");
    write(tmp.path(), "a.txt", base);
    commit_all(tmp.path());
    write(tmp.path(), "a.txt", changed);
    (tmp, repo)
}

#[test]
fn staging_a_hunk_of_repeated_blocks_ignores_a_skipped_insertion() {
    let changed = text(&with_insertion(blocks(Some(31))));
    let (tmp, repo) = changed_file(&text(&blocks(None)), &changed);

    let (file, diff) = unstaged(&repo, "a.txt");
    assert_eq!(diff.hunks.len(), 2);
    repo.stage_selection(&file, &diff, &[HunkPick::whole(1)])
        .unwrap();
    let index = String::from_utf8(indexed(tmp.path(), "a.txt")).unwrap();
    assert_eq!(index, text(&blocks(Some(31))));
}

#[test]
fn staging_two_hunks_counts_the_first_one_in_any_order() {
    let mut changed = with_insertion(blocks(Some(31)));
    changed.push("last".to_owned());
    let (tmp, repo) = changed_file(&text(&blocks(None)), &text(&changed));

    let (file, diff) = unstaged(&repo, "a.txt");
    assert_eq!(diff.hunks.len(), 3);
    repo.stage_selection(&file, &diff, &[HunkPick::whole(1), HunkPick::whole(0)])
        .unwrap();
    let index = String::from_utf8(indexed(tmp.path(), "a.txt")).unwrap();
    assert_eq!(index, text(&with_insertion(blocks(Some(31)))));
}

#[test]
fn unstaging_a_hunk_of_repeated_blocks_counts_a_still_staged_insertion() {
    let changed = text(&with_insertion(blocks(None)));
    let (tmp, repo) = changed_file(&text(&blocks(Some(31))), &changed);
    git(tmp.path(), &["add", "a.txt"]);

    let (file, diff) = staged(&repo, "a.txt", DiffOptions::default());
    assert_eq!(diff.hunks.len(), 2);
    repo.unstage_selection(&file, &diff, &[HunkPick::whole(1)])
        .unwrap();
    let index = String::from_utf8(indexed(tmp.path(), "a.txt")).unwrap();
    assert_eq!(index, text(&with_insertion(blocks(Some(31)))));
}

#[test]
fn hunks_without_context_lines_are_staged_and_unstaged_in_place() {
    let base = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";
    let changed = "one\nnew\ntwo\nTHREE\nfour\nfive\nseven\n";
    // An insertion, a modification and a removal: the content with only that
    // change, and with all the others.
    let cases = [
        (
            "one\nnew\ntwo\nthree\nfour\nfive\nsix\nseven\n",
            "one\ntwo\nTHREE\nfour\nfive\nseven\n",
        ),
        (
            "one\ntwo\nTHREE\nfour\nfive\nsix\nseven\n",
            "one\nnew\ntwo\nthree\nfour\nfive\nseven\n",
        ),
        (
            "one\ntwo\nthree\nfour\nfive\nseven\n",
            "one\nnew\ntwo\nTHREE\nfour\nfive\nsix\nseven\n",
        ),
    ];
    for (hunk, (only, others)) in cases.into_iter().enumerate() {
        let (tmp, repo) = changed_file(base, changed);
        let d = tmp.path();
        let (file, _) = unstaged(&repo, "a.txt");
        let diff = repo.unstaged_diff_with("a.txt", None, context(0)).unwrap();
        assert_eq!(diff.hunks.len(), 3);
        repo.stage_selection(&file, &diff, &[HunkPick::whole(hunk)])
            .unwrap();
        assert_eq!(String::from_utf8(indexed(d, "a.txt")).unwrap(), only);

        git(d, &["add", "a.txt"]);
        let (file, diff) = staged(&repo, "a.txt", context(0));
        repo.unstage_selection(&file, &diff, &[HunkPick::whole(hunk)])
            .unwrap();
        assert_eq!(String::from_utf8(indexed(d, "a.txt")).unwrap(), others);
    }
}

#[test]
fn removing_a_last_line_without_a_newline_keeps_the_equal_line_above() {
    let (tmp, repo) = changed_file("one\ntwo\ntwo", "one\ntwo\n");
    let (file, _) = unstaged(&repo, "a.txt");
    let diff = repo.unstaged_diff_with("a.txt", None, context(0)).unwrap();
    repo.stage_selection(&file, &diff, &[HunkPick::whole(0)])
        .unwrap();
    assert_eq!(indexed(tmp.path(), "a.txt"), b"one\ntwo\n");
}

#[test]
fn unstaging_lines_keeps_the_other_changes_of_the_hunk() {
    let (tmp, repo) = changed_file(
        "one\ntwo\nthree\nfour\nfive\n",
        "one\nTWO\nthree\nnew\nfive\n",
    );
    git(tmp.path(), &["add", "a.txt"]);

    let (file, diff) = staged(&repo, "a.txt", DiffOptions::default());
    assert_eq!(diff.hunks.len(), 1);
    repo.unstage_selection(&file, &diff, &pick(&diff, &["two", "TWO"]))
        .unwrap();
    assert_eq!(
        indexed(tmp.path(), "a.txt"),
        b"one\ntwo\nthree\nnew\nfive\n"
    );
}

#[test]
fn a_line_without_a_newline_is_not_joined_with_the_next_one() {
    // Staging the added line keeps the old last line, which then needs a newline.
    let (tmp, repo) = changed_file("one\ntwo", "one\ntwo\nthree\n");
    let (file, diff) = unstaged(&repo, "a.txt");
    repo.stage_selection(&file, &diff, &pick(&diff, &["three"]))
        .unwrap();
    assert_eq!(indexed(tmp.path(), "a.txt"), b"one\ntwo\nthree\n");

    // Bringing back the old last line in front of a line that stays staged.
    let (tmp, repo) = changed_file("one\ntwo", "one\nTWO\n");
    git(tmp.path(), &["add", "a.txt"]);
    let (file, diff) = staged(&repo, "a.txt", DiffOptions::default());
    repo.unstage_selection(&file, &diff, &pick(&diff, &["two"]))
        .unwrap();
    assert_eq!(indexed(tmp.path(), "a.txt"), b"one\ntwo\nTWO\n");
}

#[test]
fn a_diff_that_ignores_whitespace_takes_hunks_but_not_lines() {
    for whitespace in [DiffWhitespace::Eol, DiffWhitespace::All] {
        let (tmp, repo) = changed_file("one\ntwo\nthree\n", "one\nTWO\nthree\n");
        let d = tmp.path();
        let options = DiffOptions {
            whitespace,
            ..DiffOptions::default()
        };
        let is_refused =
            |result| matches!(result, Err(Error::WhitespaceIgnored { path }) if path == "a.txt");

        let (file, _) = unstaged(&repo, "a.txt");
        let diff = repo.unstaged_diff_with("a.txt", None, options).unwrap();
        let picks = pick(&diff, &["two", "TWO"]);
        assert!(is_refused(repo.stage_selection(&file, &diff, &picks)));
        assert_eq!(indexed(d, "a.txt"), b"one\ntwo\nthree\n");
        repo.stage_selection(&file, &diff, &[HunkPick::whole(0)])
            .unwrap();
        assert_eq!(indexed(d, "a.txt"), b"one\nTWO\nthree\n");

        let (file, diff) = staged(&repo, "a.txt", options);
        assert!(is_refused(repo.unstage_selection(&file, &diff, &picks)));
        assert_eq!(indexed(d, "a.txt"), b"one\nTWO\nthree\n");
        repo.unstage_selection(&file, &diff, &[HunkPick::whole(0)])
            .unwrap();
        assert_eq!(indexed(d, "a.txt"), b"one\ntwo\nthree\n");
    }
}

/// The mode `path` has in the index, `None` without an entry.
fn indexed_mode(dir: &Path, path: &str) -> Option<String> {
    let entry = String::from_utf8(git(dir, &["ls-files", "--stage", "--", path])).unwrap();
    entry
        .split(' ')
        .next()
        .map(str::to_owned)
        .filter(|mode| !mode.is_empty())
}

#[test]
fn staging_some_lines_of_a_deleted_file_keeps_the_others() {
    let cases: [(&str, &[&str], &[u8]); 4] = [
        ("one\ntwo\nthree\n", &["two"], b"one\nthree\n"),
        ("one\ntwo\nthree\n", &["one", "three"], b"two\n"),
        ("one\r\ntwo\r\n", &["one"], b"two\r\n"),
        ("one\ntwo\nthree", &["two"], b"one\nthree"),
    ];
    for (content, picked, left) in cases {
        for (chmod, mode) in [("--chmod=-x", "100644"), ("--chmod=+x", "100755")] {
            let (tmp, repo) = repo_with("false");
            let d = tmp.path();
            // The mode comes from the index alone, so this runs on every OS.
            write(d, "a.txt", content);
            git(d, &["add", chmod, "a.txt"]);
            git(d, &["commit", "-q", "-m", "one"]);
            std::fs::remove_file(d.join("a.txt")).unwrap();

            let (file, diff) = unstaged(&repo, "a.txt");
            repo.stage_selection(&file, &diff, &pick(&diff, picked))
                .unwrap();
            assert_eq!(indexed(d, "a.txt"), left);
            assert_eq!(indexed_mode(d, "a.txt").as_deref(), Some(mode));
        }
    }
}

#[test]
fn staging_every_line_of_a_deleted_file_removes_the_entry() {
    for by_line in [false, true] {
        let (tmp, repo) = changed_file("one\ntwo\n", "");
        let d = tmp.path();
        std::fs::remove_file(d.join("a.txt")).unwrap();

        let (file, diff) = unstaged(&repo, "a.txt");
        let picks = if by_line {
            pick(&diff, &["one", "two"])
        } else {
            [HunkPick::whole(0)]
        };
        repo.stage_selection(&file, &diff, &picks).unwrap();
        assert_eq!(indexed_mode(d, "a.txt"), None);
    }
}

#[test]
fn unstaging_some_lines_of_a_new_file_keeps_the_others() {
    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "a.txt", "one\ntwo\nthree\n");
    git(d, &["add", "--chmod=+x", "a.txt"]);

    let (file, diff) = staged(&repo, "a.txt", DiffOptions::default());
    repo.unstage_selection(&file, &diff, &pick(&diff, &["two"]))
        .unwrap();
    assert_eq!(indexed(d, "a.txt"), b"one\nthree\n");
    assert_eq!(indexed_mode(d, "a.txt").as_deref(), Some("100755"));
}

#[cfg(unix)]
#[test]
fn a_deleted_executable_or_symlink_is_staged_and_unstaged_with_its_mode() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let (tmp, repo) = repo_with("false");
    let d = tmp.path();
    write(d, "run.sh", "#!/bin/sh\necho\n");
    std::fs::set_permissions(d.join("run.sh"), PermissionsExt::from_mode(0o755)).unwrap();
    symlink("run.sh", d.join("link")).unwrap();
    commit_all(d);
    let before = git(d, &["ls-files", "--stage"]);

    for path in ["run.sh", "link"] {
        std::fs::remove_file(d.join(path)).unwrap();
        let (file, diff) = unstaged(&repo, path);
        repo.stage_selection(&file, &diff, &[HunkPick::whole(0)])
            .unwrap();
        assert_eq!(indexed_mode(d, path), None);
    }
    for path in ["run.sh", "link"] {
        let (file, diff) = staged(&repo, path, DiffOptions::default());
        repo.unstage_selection(&file, &diff, &[HunkPick::whole(0)])
            .unwrap();
    }
    // The same blob ids mean the same bytes.
    assert_eq!(git(d, &["ls-files", "--stage"]), before);
}
