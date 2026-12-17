//! What a project's repositories look like right now: branch, local changes,
//! ahead/behind, last fetch and last commit. The panel and tab glyphs, the
//! dropdown hints, the Overview and the Welcome aggregates all read it.
//!
//! Reading a repository runs git, so it happens on the background executor
//! ([`read_repo_status`]); [`ProjectStatus`] keeps the answers, asks for at
//! most [`MAX_IN_FLIGHT`] reads at a time and drops an answer that was
//! overtaken by a newer request.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::Context;

use git_core::{ChangedEntry, Git, Head, LogOptions, RefKind, Repo};

/// How many repositories are read at the same time.
pub(crate) const MAX_IN_FLIGHT: usize = 4;

/// Window activation re-reads every repository at most this often.
pub(crate) const ACTIVATION_MIN: Duration = Duration::from_secs(30);

/// The newest commit of the checked-out branch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LastCommit {
    pub summary: String,
    /// Unix seconds.
    pub time: i64,
}

/// A readable repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RepoInfo {
    /// The branch HEAD points at; `None` when detached.
    pub branch: Option<String>,
    pub detached: bool,
    pub ahead: usize,
    pub behind: usize,
    pub has_upstream: bool,
    pub changes: Vec<ChangedEntry>,
    pub last_fetch: Option<SystemTime>,
    pub last_commit: Option<LastCommit>,
}

/// What reading one repository found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RepoStatus {
    /// The folder is gone.
    Missing,
    /// The folder exists but is not the top of a git repository.
    NotARepository,
    Ok(RepoInfo),
}

/// The numbers the panel, the tabs and the dropdown show for one repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatusSummary {
    pub changes: usize,
    pub ahead: usize,
    pub behind: usize,
}

impl RepoStatus {
    /// The glyph numbers; `None` unless the repository was read.
    pub(crate) fn summary(&self) -> Option<StatusSummary> {
        match self {
            RepoStatus::Ok(info) => Some(StatusSummary {
                changes: info.changes.len(),
                ahead: info.ahead,
                behind: info.behind,
            }),
            RepoStatus::Missing | RepoStatus::NotARepository => None,
        }
    }
}

/// The Welcome screen's line about a project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Aggregate {
    /// Repositories with local changes.
    pub with_changes: usize,
    /// Commits to pull, summed over the repositories.
    pub to_pull: usize,
    /// Commits to push, summed over the repositories.
    pub to_push: usize,
    /// Repositories that could not be read (folder missing, not a repository).
    pub unreadable: usize,
}

impl Aggregate {
    pub(crate) fn is_clean(&self) -> bool {
        self.with_changes == 0 && self.to_pull == 0 && self.to_push == 0 && self.unreadable == 0
    }
}

/// Counts what `statuses` hold; a repository that could not be read adds to
/// `unreadable` only, so a project is never called clean on a partial read.
pub(crate) fn aggregate<'a>(statuses: impl IntoIterator<Item = &'a RepoStatus>) -> Aggregate {
    let mut total = Aggregate::default();
    for status in statuses {
        match status {
            RepoStatus::Ok(info) => {
                total.with_changes += usize::from(!info.changes.is_empty());
                total.to_pull += info.behind;
                total.to_push += info.ahead;
            }
            RepoStatus::Missing | RepoStatus::NotARepository => total.unreadable += 1,
        }
    }
    total
}

/// Reads the repository at `path`. Blocking: call it off the UI thread.
pub(crate) fn read_repo_status(git: &Arc<Git>, path: &Path) -> RepoStatus {
    if !path.is_dir() {
        return RepoStatus::Missing;
    }
    // A project lists repository roots. `Repo::open` alone would walk up and
    // report the repository that happens to contain a plain folder.
    if !path.join(".git").exists() {
        return RepoStatus::NotARepository;
    }
    let repo = match Repo::open(git.clone(), path) {
        Ok(repo) => repo,
        Err(error) => {
            log::warn!("could not open {}: {error}", path.display());
            return RepoStatus::NotARepository;
        }
    };

    let (branch, detached) = match repo.head() {
        Ok(Head::Branch { name, .. }) => (Some(name), false),
        Ok(Head::Detached(_)) => (None, true),
        Err(error) => {
            log::warn!("could not read HEAD of {}: {error}", path.display());
            (None, false)
        }
    };
    let (mut ahead, mut behind, mut has_upstream) = (0, 0, false);
    if let Some(name) = &branch {
        match repo.refs() {
            Ok(refs) => {
                if let Some(local) = refs.iter().find(|reference| {
                    reference.kind == RefKind::LocalBranch && &reference.name == name
                }) {
                    ahead = local.ahead;
                    behind = local.behind;
                    has_upstream = local.upstream.is_some();
                }
            }
            Err(error) => log::warn!("could not read the refs of {}: {error}", path.display()),
        }
    }
    let changes = match repo.changed_entries() {
        Ok(changes) => changes,
        Err(error) => {
            log::warn!("could not read the changes of {}: {error}", path.display());
            Vec::new()
        }
    };
    let last_commit = match repo.log(&LogOptions {
        all: false,
        max_count: Some(1),
        ..LogOptions::default()
    }) {
        Ok(mut log) => log
            .next()
            .and_then(|commit| commit.ok())
            .map(|commit| LastCommit {
                summary: commit.summary,
                time: commit.author_time,
            }),
        Err(error) => {
            log::warn!(
                "could not read the last commit of {}: {error}",
                path.display()
            );
            None
        }
    };
    RepoStatus::Ok(RepoInfo {
        branch,
        detached,
        ahead,
        behind,
        has_upstream,
        changes,
        last_fetch: repo.last_fetch_time(),
        last_commit,
    })
}

/// Whether `last` is old enough (`min`) for another throttled refresh at `now`.
pub(crate) fn throttle_due(last: Option<Instant>, now: Instant, min: Duration) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= min)
}

/// The statuses of a set of repositories, kept up to date on request.
pub(crate) struct ProjectStatus {
    git: Option<Arc<Git>>,
    statuses: HashMap<PathBuf, RepoStatus>,
    /// Bumped by every request for a path; a read that started under an older
    /// number is stale when it ends.
    generation: HashMap<PathBuf, u64>,
    queue: VecDeque<PathBuf>,
    in_flight: usize,
    /// When [`Self::refresh_throttled`] last went through.
    last_all: Option<Instant>,
}

impl ProjectStatus {
    pub(crate) fn new(git: Option<Arc<Git>>) -> Self {
        Self {
            git,
            statuses: HashMap::new(),
            generation: HashMap::new(),
            queue: VecDeque::new(),
            in_flight: 0,
            last_all: None,
        }
    }

    /// The git handle changed (a Retry after a failed resolve).
    pub(crate) fn set_git(&mut self, git: Option<Arc<Git>>) {
        self.git = git;
    }

    /// The last answer for `path`; `None` until the first read ends.
    pub(crate) fn status(&self, path: &Path) -> Option<&RepoStatus> {
        self.statuses.get(path)
    }

    /// Forgets repositories that left the project.
    pub(crate) fn forget(&mut self, paths: &[PathBuf]) {
        for path in paths {
            self.statuses.remove(path);
            // A bumped generation makes a read still running drop its answer.
            *self.generation.entry(path.clone()).or_default() += 1;
        }
        self.queue.retain(|queued| !paths.contains(queued));
    }

    /// Reads `paths` again. A read of one of them that is running now is
    /// outdated by this request; the answers arrive through `cx.notify()`.
    pub(crate) fn refresh(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        cx: &mut Context<Self>,
    ) {
        for path in paths {
            *self.generation.entry(path.clone()).or_default() += 1;
            if !self.queue.contains(&path) {
                self.queue.push_back(path);
            }
        }
        self.pump(cx);
    }

    /// [`Self::refresh`] for window activation: does nothing when the last
    /// throttled refresh was less than [`ACTIVATION_MIN`] ago. Returns whether
    /// it ran.
    pub(crate) fn refresh_throttled(
        &mut self,
        paths: impl IntoIterator<Item = PathBuf>,
        now: Instant,
        cx: &mut Context<Self>,
    ) -> bool {
        if !throttle_due(self.last_all, now, ACTIVATION_MIN) {
            return false;
        }
        self.last_all = Some(now);
        self.refresh(paths, cx);
        true
    }

    /// Starts reads while slots are free.
    fn pump(&mut self, cx: &mut Context<Self>) {
        let Some(git) = self.git.clone() else {
            self.queue.clear();
            return;
        };
        while self.in_flight < MAX_IN_FLIGHT {
            let Some(path) = self.queue.pop_front() else {
                break;
            };
            self.in_flight += 1;
            let generation = self.generation.get(&path).copied().unwrap_or_default();
            let git = git.clone();
            cx.spawn(async move |this, cx| {
                let read = path.clone();
                let status = cx
                    .background_executor()
                    .spawn(async move { read_repo_status(&git, &read) })
                    .await;
                this.update(cx, |this, cx| {
                    this.in_flight = this.in_flight.saturating_sub(1);
                    this.finish(path, generation, status, cx);
                    this.pump(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    /// Takes an answer unless a newer request for its path overtook it.
    /// Returns whether it was taken.
    pub(crate) fn finish(
        &mut self,
        path: PathBuf,
        generation: u64,
        status: RepoStatus,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.generation.get(&path).copied().unwrap_or_default() != generation {
            return false;
        }
        if self.statuses.get(&path) != Some(&status) {
            self.statuses.insert(path, status);
            cx.notify();
        }
        true
    }

    /// The generation a read of `path` started now would carry.
    #[cfg(test)]
    pub(crate) fn generation_for_test(&self, path: &Path) -> u64 {
        self.generation.get(path).copied().unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn in_flight_for_test(&self) -> usize {
        self.in_flight
    }

    #[cfg(test)]
    pub(crate) fn queued_for_test(&self) -> usize {
        self.queue.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{self, TempRepo};
    use gpui::{AppContext, TestAppContext};

    fn commit(repo: &Path, file: &str, text: &str) {
        std::fs::write(repo.join(file), text).expect("write");
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", text]] {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn info(status: RepoStatus) -> RepoInfo {
        match status {
            RepoStatus::Ok(info) => info,
            other => panic!("expected a readable repository, got {other:?}"),
        }
    }

    #[test]
    fn a_clean_repository_reads_as_ok_with_no_changes() {
        let repo = TempRepo::new("status-clean");
        commit(repo.path(), "a.txt", "first");
        let info = info(read_repo_status(&test_support::git(), repo.path()));
        assert!(info.changes.is_empty());
        assert_eq!(info.branch.as_deref(), Some("main"));
        assert!(!info.detached);
        assert_eq!(info.last_commit.expect("a commit").summary, "first");
        assert_eq!((info.ahead, info.behind, info.has_upstream), (0, 0, false));
    }

    #[test]
    fn modified_added_and_untracked_files_are_listed() {
        let repo = TempRepo::new("status-dirty");
        commit(repo.path(), "a.txt", "first");
        std::fs::write(repo.path().join("a.txt"), "changed").expect("modify");
        std::fs::write(repo.path().join("new.txt"), "new").expect("new file");
        std::fs::write(repo.path().join("staged.txt"), "staged").expect("staged file");
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["add", "staged.txt"])
            .output()
            .expect("git runs");
        assert!(out.status.success());
        let info = info(read_repo_status(&test_support::git(), repo.path()));
        let letter = |path: &str| {
            info.changes
                .iter()
                .find(|entry| entry.path == path)
                .map(|entry| entry.status)
        };
        assert_eq!(letter("a.txt"), Some('M'));
        assert_eq!(letter("staged.txt"), Some('A'));
        assert_eq!(letter("new.txt"), Some('?'));
    }

    #[test]
    fn a_missing_folder_and_a_plain_folder_are_told_apart() {
        let git = test_support::git();
        let gone = std::env::temp_dir().join(format!("gitwarp-no-such-{}", std::process::id()));
        assert_eq!(read_repo_status(&git, &gone), RepoStatus::Missing);
        let plain = std::env::temp_dir().join(format!("gitwarp-plain-{}", std::process::id()));
        std::fs::create_dir_all(&plain).expect("make a plain folder");
        assert_eq!(read_repo_status(&git, &plain), RepoStatus::NotARepository);
        let _ = std::fs::remove_dir_all(&plain);
    }

    fn with_info(changes: usize, ahead: usize, behind: usize) -> RepoStatus {
        RepoStatus::Ok(RepoInfo {
            branch: Some("main".into()),
            detached: false,
            ahead,
            behind,
            has_upstream: true,
            changes: (0..changes)
                .map(|i| ChangedEntry {
                    path: format!("f{i}"),
                    status: 'M',
                })
                .collect(),
            last_fetch: None,
            last_commit: None,
        })
    }

    #[test]
    fn aggregate_counts_repositories_with_changes_and_sums_the_commits() {
        let all = [
            with_info(3, 1, 0),
            with_info(0, 0, 4),
            with_info(1, 0, 1),
            RepoStatus::Missing,
            RepoStatus::NotARepository,
        ];
        let total = aggregate(&all);
        assert_eq!(
            total,
            Aggregate {
                with_changes: 2,
                to_pull: 5,
                to_push: 1,
                unreadable: 2
            }
        );
        assert!(!total.is_clean());
    }

    #[test]
    fn a_project_with_unreadable_repositories_is_not_clean() {
        let partial = aggregate(&[with_info(0, 0, 0), RepoStatus::Missing]);
        assert!(!partial.is_clean(), "one folder is missing");
        assert_eq!(partial.unreadable, 1);
        let none_read = aggregate(&[RepoStatus::Missing, RepoStatus::NotARepository]);
        assert!(!none_read.is_clean());
        assert_eq!(none_read.unreadable, 2);
    }

    #[test]
    fn aggregate_of_clean_repositories_is_clean() {
        let total = aggregate(&[with_info(0, 0, 0), with_info(0, 0, 0)]);
        assert!(total.is_clean());
        assert!(aggregate(&[]).is_clean());
    }

    #[test]
    fn the_throttle_lets_the_first_call_and_one_after_the_interval_through() {
        let start = Instant::now();
        assert!(throttle_due(None, start, ACTIVATION_MIN));
        assert!(!throttle_due(
            Some(start),
            start + Duration::from_secs(29),
            ACTIVATION_MIN
        ));
        assert!(throttle_due(
            Some(start),
            start + Duration::from_secs(30),
            ACTIVATION_MIN
        ));
    }

    #[gpui::test]
    fn a_stale_result_is_dropped(cx: &mut TestAppContext) {
        let status = cx.new(|_| ProjectStatus::new(None));
        let path = PathBuf::from("/some/repo");
        status.update(cx, |status, cx| {
            // A read starts under generation 1; a second request overtakes it.
            status.refresh([path.clone()], cx);
            let started = status.generation_for_test(&path);
            status.refresh([path.clone()], cx);
            assert!(
                !status.finish(path.clone(), started, with_info(1, 0, 0), cx),
                "the older answer was taken"
            );
            assert!(status.status(&path).is_none());
            let current = status.generation_for_test(&path);
            assert!(status.finish(path.clone(), current, with_info(2, 0, 0), cx));
            assert_eq!(
                status
                    .status(&path)
                    .and_then(RepoStatus::summary)
                    .map(|s| s.changes),
                Some(2)
            );
            // And an answer older than the stored one cannot replace it.
            assert!(!status.finish(path.clone(), started, with_info(9, 0, 0), cx));
            assert_eq!(
                status
                    .status(&path)
                    .and_then(RepoStatus::summary)
                    .map(|s| s.changes),
                Some(2)
            );
        });
    }

    #[gpui::test]
    fn at_most_four_reads_run_at_once(cx: &mut TestAppContext) {
        let repos: Vec<TempRepo> = (0..6)
            .map(|i| {
                let repo = TempRepo::new(&format!("status-queue-{i}"));
                commit(repo.path(), "a.txt", "one");
                repo
            })
            .collect();
        let status = cx.new(|_| ProjectStatus::new(Some(test_support::git())));
        status.update(cx, |status, cx| {
            status.refresh(repos.iter().map(|repo| repo.path().to_path_buf()), cx);
            assert_eq!(status.in_flight_for_test(), MAX_IN_FLIGHT);
            assert_eq!(status.queued_for_test(), 2);
        });
        cx.run_until_parked();
        status.read_with(cx, |status, _| {
            assert_eq!(status.in_flight_for_test(), 0);
            assert_eq!(status.queued_for_test(), 0);
            for repo in &repos {
                assert!(
                    status.status(repo.path()).is_some(),
                    "a repository was not read"
                );
            }
        });
    }
}
