//! File-system scan of a folder for git repositories (no git process).
//!
//! Used when a project is created from a folder, rescanned or opened. Only
//! `std::fs` is used: symlinks are never followed, a found repository is not
//! descended into, and linked worktrees are not reported (they belong to
//! their main repository). Unreadable folders are skipped silently: git-core
//! only exposes its warning sink inside the status module.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::location::{git_dir_of, is_linked_worktree};

/// Limits of [`find_repositories`].
#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// How deep to look; the root is depth 0, so `root/a/b` is depth 2.
    pub max_depth: usize,
    /// Folder names that are never entered.
    pub skip: Vec<String>,
    /// At most this many folders are examined; the result is then `truncated`.
    pub max_dirs: usize,
    /// Set from another thread to stop the walk: it returns what it has found
    /// so far, `truncated`. `None` never cancels.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_depth: 3,
            skip: ["node_modules", "target", ".git"].map(String::from).into(),
            max_dirs: 20_000,
            cancel: None,
        }
    }
}

/// A repository found by [`find_repositories`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundRepo {
    /// Its folder, joined onto the scan root.
    pub path: PathBuf,
    /// The checked-out branch from `HEAD`; `None` when detached or unreadable.
    pub branch: Option<String>,
}

/// What [`find_repositories`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanResult {
    /// Repositories below the root, sorted by path.
    pub repos: Vec<FoundRepo>,
    /// The root itself is a repository; nothing below it was scanned.
    pub root_is_repo: bool,
    /// The scan stopped at `max_dirs`; `repos` may be incomplete.
    pub truncated: bool,
}

/// Scans `root` for repositories (folders with a `.git` entry).
pub fn find_repositories(root: &Path, options: &ScanOptions) -> ScanResult {
    let mut result = ScanResult::default();
    if has_dot_git(root) {
        result.root_is_repo = true;
        return result;
    }
    let mut visited = 1usize;
    walk(root, 0, options, &mut visited, &mut result);
    result.repos.sort_by(|a, b| a.path.cmp(&b.path));
    result
}

fn has_dot_git(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join(".git")).is_ok()
}

fn walk(
    dir: &Path,
    depth: usize,
    options: &ScanOptions,
    visited: &mut usize,
    result: &mut ScanResult,
) {
    if depth >= options.max_depth {
        return;
    }
    // Unreadable folder: skipped.
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|entry| {
            let name = entry.file_name();
            !options.skip.iter().any(|skip| name == skip.as_str())
        })
        .map(|entry| entry.path())
        .collect();
    children.sort();
    for child in children {
        let cancelled = options
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed));
        if cancelled || *visited >= options.max_dirs {
            result.truncated = true;
            return;
        }
        *visited += 1;
        // `file_type` of a `read_dir` entry does not follow symlinks, so
        // links never get here.
        if has_dot_git(&child) {
            if !is_linked_worktree(&child) {
                result.repos.push(FoundRepo {
                    branch: head_branch(&child),
                    path: child,
                });
            }
            continue;
        }
        walk(&child, depth + 1, options, visited, result);
        if result.truncated {
            return;
        }
    }
}

/// `ref: refs/heads/<name>` in `HEAD` gives the name; a detached HEAD gives `None`.
fn head_branch(repo: &Path) -> Option<String> {
    let git_dir = git_dir_of(repo)?;
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let name = head.trim().strip_prefix("ref:")?.trim();
    name.strip_prefix("refs/heads/").map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(root: &Path, rel: &str) {
        let dir = root.join(rel).join(".git");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    fn paths(root: &Path, result: &ScanResult) -> Vec<String> {
        result
            .repos
            .iter()
            .map(|r| {
                r.path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect()
    }

    #[test]
    fn finds_depth_one_to_three_sorted_but_not_four() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repo(root, "zeta");
        repo(root, "libs/shared");
        repo(root, "a/b/c");
        repo(root, "a/b/c2/d");
        let found = find_repositories(root, &ScanOptions::default());
        assert_eq!(paths(root, &found), ["a/b/c", "libs/shared", "zeta"]);
        assert!(!found.root_is_repo && !found.truncated);
    }

    #[test]
    fn skips_node_modules_and_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repo(root, "node_modules/x");
        repo(root, "target/y");
        repo(root, "ok");
        let found = find_repositories(root, &ScanOptions::default());
        assert_eq!(paths(root, &found), ["ok"]);
    }

    #[test]
    fn does_not_descend_into_a_found_repository() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repo(root, "outer");
        repo(root, "outer/inner");
        let found = find_repositories(root, &ScanOptions::default());
        assert_eq!(paths(root, &found), ["outer"]);
    }

    #[test]
    fn root_that_is_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        repo(dir.path(), "");
        repo(dir.path(), "child");
        let found = find_repositories(dir.path(), &ScanOptions::default());
        assert!(found.root_is_repo);
        assert!(found.repos.is_empty());
    }

    #[test]
    fn branch_comes_from_head() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repo(root, "on_branch");
        repo(root, "detached");
        fs::write(root.join("on_branch/.git/HEAD"), "ref: refs/heads/feat/x\n").unwrap();
        fs::write(
            root.join("detached/.git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        let found = find_repositories(root, &ScanOptions::default());
        assert_eq!(found.repos[0].branch, None);
        assert_eq!(found.repos[1].branch.as_deref(), Some("feat/x"));
    }

    #[test]
    fn max_dirs_truncates() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..20 {
            fs::create_dir(dir.path().join(format!("d{i:02}"))).unwrap();
        }
        let options = ScanOptions {
            max_dirs: 5,
            ..ScanOptions::default()
        };
        assert!(find_repositories(dir.path(), &options).truncated);
        assert!(!find_repositories(dir.path(), &ScanOptions::default()).truncated);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loop_terminates_and_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repo(root, "real");
        fs::create_dir(root.join("sub")).unwrap();
        std::os::unix::fs::symlink(root, root.join("sub/loop")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let found = find_repositories(root, &ScanOptions::default());
        assert_eq!(paths(root, &found), ["real"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subdir_is_skipped() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        repo(root, "a");
        repo(root, "z");
        let locked = root.join("m");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let found = find_repositories(root, &ScanOptions::default());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(paths(root, &found), ["a", "z"]);
    }
}
