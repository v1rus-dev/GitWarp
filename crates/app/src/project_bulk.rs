//! Fetch, Pull and Push over the repositories of a project.
//!
//! The pure part decides what a repository's answer means: [`preflight`] skips
//! (or finishes) a repository without touching the network, [`classify`] turns
//! what [`Job::run`] returned into one [`RepoOutcome`], [`BulkSummary`] words
//! the result toast and [`BulkQueue`] keeps at most [`MAX_PARALLEL`] jobs
//! running. [`ProjectBulk`] is the run's state, owned by the
//! [`ProjectSession`](crate::project_session::ProjectSession), which does the
//! gluing: it reads a repository ([`read_facts`]), asks [`prepare`] whether
//! there is anything to do, runs the job on the background executor
//! ([`run_blocking`]) and records the outcome.
//!
//! Credentials follow the single-repository path exactly: the accounts of the
//! settings answer git's prompts for their own host only
//! ([`remote_accounts::job_credentials`]), a remote with several fitting
//! accounts and no remembered choice is skipped (never guessed), and prompts
//! that no account answers go through the Workspace's prompt loop one at a
//! time, naming the repository.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use git_core::network::{CancelToken, FetchOptions, NetworkContext, NetworkOutcome, PushOptions};
use git_core::{Error, Git, Head, Ref, RefKind, Repo};
use gpui::{
    percentage, svg, Animation, AnimationExt, App, ElementId, Hsla, IntoElement, Pixels,
    SharedString, Styled, Transformation,
};
use ui::{IconName, ToastKind};

use crate::network_ops::{self, Job};
use crate::network_service::{HostKeyAsker, JobAuth, JobGuard, JobOrigin, NetworkService};
use crate::remote_accounts::{self, JobCredentials, RemoteTargets};
use crate::settings::AccountRecord;

/// How many repositories are processed at the same time. A job blocks one
/// background worker for its whole duration; this is under the executor's
/// thread count.
pub(crate) const MAX_PARALLEL: usize = 4;

/// What a bulk run does to every repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum BulkKind {
    Fetch,
    Pull,
    Push,
}

impl BulkKind {
    /// The job of one repository: Fetch fetches every remote (with tags and
    /// pruning, as the toolbar's Fetch), Pull and Push act on the checked-out
    /// branch.
    pub(crate) fn job(self) -> Job {
        match self {
            BulkKind::Fetch => Job::Fetch(FetchOptions {
                remote: None,
                tags: true,
                prune: true,
            }),
            BulkKind::Pull => Job::Pull,
            BulkKind::Push => Job::Push { branch: None },
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            BulkKind::Fetch => IconName::Fetch,
            BulkKind::Pull => IconName::Down,
            BulkKind::Push => IconName::Up,
        }
    }

    /// "Fetch", "Pull", "Push".
    pub(crate) fn noun(self) -> SharedString {
        match self {
            BulkKind::Fetch => ui::t!("projects.bulk.noun.fetch"),
            BulkKind::Pull => ui::t!("projects.bulk.noun.pull"),
            BulkKind::Push => ui::t!("projects.bulk.noun.push"),
        }
    }

    /// "Last pull failed: {msg}", the tooltip of a failed repository's glyph.
    pub(crate) fn last_failed(self, msg: &str) -> SharedString {
        match self {
            BulkKind::Fetch => ui::t!("projects.bulk.last_failed.fetch", msg = msg),
            BulkKind::Pull => ui::t!("projects.bulk.last_failed.pull", msg = msg),
            BulkKind::Push => ui::t!("projects.bulk.last_failed.push", msg = msg),
        }
    }

    /// "Fetching", "Pulling", "Pushing".
    pub(crate) fn verb(self) -> SharedString {
        match self {
            BulkKind::Fetch => ui::t!("network.verb.fetching"),
            BulkKind::Pull => ui::t!("network.verb.pulling"),
            BulkKind::Push => ui::t!("network.verb.pushing"),
        }
    }

    /// "Fetched", "Pulled", "Pushed".
    pub(crate) fn past(self) -> SharedString {
        match self {
            BulkKind::Fetch => ui::t!("projects.bulk.past.fetch"),
            BulkKind::Pull => ui::t!("projects.bulk.past.pull"),
            BulkKind::Push => ui::t!("projects.bulk.past.push"),
        }
    }

    /// The state cell of a repository that is being processed: "Pulling…".
    pub(crate) fn running_label(self) -> SharedString {
        match self {
            BulkKind::Fetch => ui::t!("projects.bulk.run.fetch"),
            BulkKind::Pull => ui::t!("projects.bulk.run.pull"),
            BulkKind::Push => ui::t!("projects.bulk.run.push"),
        }
    }

    /// The label of the Overview button: "Pull all", or "Pull 2 selected".
    pub(crate) fn button_label(self, selected: Option<usize>) -> SharedString {
        match (self, selected) {
            (BulkKind::Fetch, None) => ui::t!("projects.bulk.label.fetch_all"),
            (BulkKind::Pull, None) => ui::t!("projects.bulk.label.pull_all"),
            (BulkKind::Push, None) => ui::t!("projects.bulk.label.push_all"),
            (BulkKind::Fetch, Some(n)) => ui::t!("projects.bulk.label.fetch_n", n = n),
            (BulkKind::Pull, Some(n)) => ui::t!("projects.bulk.label.pull_n", n = n),
            (BulkKind::Push, Some(n)) => ui::t!("projects.bulk.label.push_n", n = n),
        }
    }
}

/// What happened to one repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RepoOutcome {
    /// The operation changed something.
    Ok(String),
    /// There was nothing to do.
    UpToDate(String),
    /// Left exactly as it was, with the reason.
    Skipped(String),
    Failed(String),
}

impl RepoOutcome {
    pub(crate) fn message(&self) -> &str {
        match self {
            RepoOutcome::Ok(message)
            | RepoOutcome::UpToDate(message)
            | RepoOutcome::Skipped(message)
            | RepoOutcome::Failed(message) => message,
        }
    }

    pub(crate) fn is_failed(&self) -> bool {
        matches!(self, RepoOutcome::Failed(_))
    }

    /// The toast kind of a run over this one repository.
    pub(crate) fn toast_kind(&self) -> ToastKind {
        match self {
            RepoOutcome::Ok(_) | RepoOutcome::UpToDate(_) => ToastKind::Ok,
            RepoOutcome::Skipped(_) => ToastKind::Warn,
            RepoOutcome::Failed(_) => ToastKind::Error,
        }
    }
}

/// What is known about a repository before anything runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RepoSnapshot {
    pub detached: bool,
    pub has_upstream: bool,
    pub upstream_gone: bool,
    pub ahead: usize,
    pub behind: usize,
    pub remotes: usize,
    /// Another operation runs in the repository's live view.
    pub busy: bool,
    /// A remote the job contacts has several fitting accounts and none was
    /// chosen: its name.
    pub needs_account_choice: Option<String>,
}

fn skipped(text: SharedString) -> Option<RepoOutcome> {
    Some(RepoOutcome::Skipped(text.to_string()))
}

/// The outcome of a repository that is skipped, or already finished, without
/// the network; `None` when the job has to run.
///
/// A skip that needs no network (nothing to push, no upstream) comes before
/// the account choice: a repository with nothing to do never asks which
/// account to use.
pub(crate) fn preflight(kind: BulkKind, snapshot: &RepoSnapshot) -> Option<RepoOutcome> {
    if snapshot.busy {
        return skipped(ui::t!("projects.bulk.skip.busy"));
    }
    let local = match kind {
        BulkKind::Fetch => (snapshot.remotes == 0)
            .then(|| skipped(ui::t!("projects.bulk.skip.no_remote")))
            .flatten(),
        BulkKind::Pull => {
            if snapshot.detached {
                skipped(ui::t!("projects.bulk.skip.detached"))
            } else if snapshot.upstream_gone {
                skipped(ui::t!("projects.bulk.skip.upstream_gone"))
            } else if !snapshot.has_upstream {
                skipped(ui::t!("projects.bulk.skip.no_upstream"))
            } else {
                None
            }
        }
        BulkKind::Push => {
            if snapshot.detached {
                skipped(ui::t!("projects.bulk.skip.detached"))
            } else if !snapshot.has_upstream {
                // Bulk Push never creates an upstream.
                skipped(ui::t!("projects.bulk.skip.no_upstream"))
            } else if snapshot.upstream_gone {
                skipped(ui::t!("projects.bulk.skip.upstream_gone"))
            } else if snapshot.ahead == 0 {
                Some(RepoOutcome::UpToDate(
                    ui::t!("projects.bulk.nothing_to_push").to_string(),
                ))
            } else if snapshot.behind > 0 {
                skipped(ui::t!("projects.bulk.skip.diverged"))
            } else {
                None
            }
        }
    };
    local.or_else(|| {
        snapshot
            .needs_account_choice
            .as_ref()
            .and_then(|remote| skipped(ui::t!("projects.bulk.skip.account", remote = remote)))
    })
}

/// The first non-empty line of `text`.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_owned()
}

/// The line git itself gives as the cause of `error`, without the command
/// wrapper and the `fatal:` / `error:` prefix.
fn git_cause(error: &Error) -> String {
    let text = match error {
        Error::Git { stderr, .. } => stderr.clone(),
        other => other.to_string(),
    };
    let lines = || text.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines()
        .find(|l| l.starts_with("fatal:") || l.starts_with("error:"))
        .or_else(|| lines().next())
        .unwrap_or_default();
    line.trim_start_matches("fatal:")
        .trim_start_matches("error:")
        .trim()
        .to_owned()
}

/// What `result` of running the job of `kind` means for the repository.
/// `commits` is the number of commits pulled (Pull) or pushed (Push) when
/// known.
pub(crate) fn classify(
    kind: BulkKind,
    result: &Result<NetworkOutcome, Error>,
    commits: Option<usize>,
) -> RepoOutcome {
    match result {
        Ok(outcome) => match kind {
            BulkKind::Fetch => {
                if outcome.changed {
                    RepoOutcome::Ok(ui::t!("projects.bulk.fetched").to_string())
                } else {
                    RepoOutcome::UpToDate(ui::t!("projects.bulk.up_to_date").to_string())
                }
            }
            BulkKind::Pull => {
                let already = outcome
                    .lines
                    .iter()
                    .any(|line| line.contains("Already up to date"));
                match commits {
                    _ if already => {
                        RepoOutcome::UpToDate(ui::t!("projects.bulk.up_to_date").to_string())
                    }
                    Some(0) => {
                        RepoOutcome::UpToDate(ui::t!("projects.bulk.up_to_date").to_string())
                    }
                    Some(n) => RepoOutcome::Ok(
                        ui::i18n::t_count("projects.bulk.pulled", n as u64, &[]).to_string(),
                    ),
                    None => RepoOutcome::Ok(ui::t!("projects.bulk.pulled_plain").to_string()),
                }
            }
            BulkKind::Push => {
                let failure = outcome
                    .targets
                    .iter()
                    .find_map(|target| target.result.as_ref().err());
                match (failure, commits) {
                    (Some(text), _) => RepoOutcome::Failed(network_ops::target_failure(text).0),
                    (None, Some(n)) if n > 0 => RepoOutcome::Ok(
                        ui::i18n::t_count("projects.bulk.pushed", n as u64, &[]).to_string(),
                    ),
                    (None, _) => RepoOutcome::Ok(ui::t!("projects.bulk.pushed_plain").to_string()),
                }
            }
        },
        Err(error) => {
            let lower = error.to_string().to_lowercase();
            if kind == BulkKind::Pull
                && (lower.contains("would be overwritten") || lower.contains("your local changes"))
            {
                return RepoOutcome::Skipped(ui::t!("projects.bulk.skip.overwrite").to_string());
            }
            if kind == BulkKind::Pull
                && (lower.contains("diverging") || lower.contains("not possible to fast-forward"))
            {
                return RepoOutcome::Skipped(ui::t!("projects.bulk.skip.diverged").to_string());
            }
            let friendly = network_ops::friendly_error(error);
            if friendly == error.to_string() {
                // Not worded by us: git's own cause, without the
                // "git pull failed (exit 1): fatal: " wrapper.
                return RepoOutcome::Failed(git_cause(error));
            }
            RepoOutcome::Failed(first_line(&friendly))
        }
    }
}

/// How a finished run went, in numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BulkSummary {
    pub ok: usize,
    pub up_to_date: usize,
    pub skipped: usize,
    pub failed: usize,
    pub total: usize,
}

impl BulkSummary {
    pub(crate) fn of<'a>(outcomes: impl IntoIterator<Item = &'a RepoOutcome>) -> Self {
        let mut summary = Self::default();
        for outcome in outcomes {
            summary.total += 1;
            match outcome {
                RepoOutcome::Ok(_) => summary.ok += 1,
                RepoOutcome::UpToDate(_) => summary.up_to_date += 1,
                RepoOutcome::Skipped(_) => summary.skipped += 1,
                RepoOutcome::Failed(_) => summary.failed += 1,
            }
        }
        summary
    }

    /// Warn when anything failed.
    pub(crate) fn toast_kind(&self) -> ToastKind {
        if self.failed > 0 {
            ToastKind::Warn
        } else {
            ToastKind::Ok
        }
    }

    /// "Pulled 3 of 6 · 2 up to date · 1 skipped · 0 failed".
    pub(crate) fn text(&self, kind: BulkKind) -> String {
        ui::t!(
            "projects.bulk.summary",
            past = kind.past(),
            ok = self.ok,
            n = self.total,
            up = self.up_to_date,
            skip = self.skipped,
            err = self.failed
        )
        .to_string()
    }
}

/// The toast that ends a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FinishToast {
    pub kind: ToastKind,
    pub text: String,
    /// The toast carries a Details button (a run over several repositories).
    pub details: bool,
}

/// The toast of a run whose repositories ended as `rows` (name, outcome):
/// "{name}: {message}" for one repository, else the summary line. `None` for
/// a run that did nothing.
pub(crate) fn finish_toast(
    kind: BulkKind,
    rows: &[(SharedString, RepoOutcome)],
) -> Option<FinishToast> {
    match rows {
        [] => None,
        [(name, outcome)] => Some(FinishToast {
            kind: outcome.toast_kind(),
            text: format!("{name}: {}", outcome.message()),
            details: false,
        }),
        rows => {
            let summary = BulkSummary::of(rows.iter().map(|(_, outcome)| outcome));
            Some(FinishToast {
                kind: summary.toast_kind(),
                text: summary.text(kind),
                details: true,
            })
        }
    }
}

/// The repositories of `results` that failed, in order: what Retry failed runs
/// again.
pub(crate) fn retry_failed(results: &[(PathBuf, RepoOutcome)]) -> Vec<PathBuf> {
    results
        .iter()
        .filter(|(_, outcome)| outcome.is_failed())
        .map(|(path, _)| path.clone())
        .collect()
}

/// The repositories waiting for their turn, and how many run now.
#[derive(Clone, Debug)]
pub(crate) struct BulkQueue {
    pending: VecDeque<PathBuf>,
    running: usize,
    max: usize,
}

impl BulkQueue {
    pub(crate) fn new(ids: impl IntoIterator<Item = PathBuf>, max: usize) -> Self {
        Self {
            pending: ids.into_iter().collect(),
            running: 0,
            max,
        }
    }

    /// The next repository to start, unless `max` run already.
    pub(crate) fn start_next(&mut self) -> Option<PathBuf> {
        if self.running >= self.max {
            return None;
        }
        let next = self.pending.pop_front()?;
        self.running += 1;
        Some(next)
    }

    /// One running repository ended.
    pub(crate) fn finish_one(&mut self) {
        self.running = self.running.saturating_sub(1);
    }

    /// Nothing unstarted is left; the running ones are not touched.
    pub(crate) fn cancel(&mut self) {
        self.pending.clear();
    }

    /// Nothing waits and nothing runs.
    pub(crate) fn is_done(&self) -> bool {
        self.pending.is_empty() && self.running == 0
    }
}

/// What the Overview's state column and the panel show about a repository
/// that took part in a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CellState {
    Running(BulkKind),
    Done(RepoOutcome),
}

/// The run in progress, in numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveRun {
    pub kind: BulkKind,
    /// How many repositories were started so far.
    pub started: usize,
    pub total: usize,
    pub finished: usize,
}

impl ActiveRun {
    /// "Pulling 2 of 6…": the status bar's text.
    pub(crate) fn progress_text(&self) -> SharedString {
        ui::t!(
            "projects.bulk.progress",
            verb = self.kind.verb(),
            i = self.started.min(self.total),
            n = self.total
        )
    }

    pub(crate) fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.
        } else {
            self.finished as f32 / self.total as f32
        }
    }
}

/// A copy of the run state for the views that draw it.
#[derive(Clone, Debug, Default)]
pub(crate) struct BulkView {
    pub active: Option<ActiveRun>,
    /// The state of every repository that took part in a run (the last result
    /// stays until the repository takes part in another run).
    pub cells: HashMap<PathBuf, CellState>,
}

impl BulkView {
    /// A run is going: starting another is not possible.
    pub(crate) fn busy(&self) -> bool {
        self.active.is_some()
    }

    /// The repository is being processed now.
    pub(crate) fn is_running(&self, path: &Path) -> bool {
        matches!(self.cells.get(path), Some(CellState::Running(_)))
    }
}

/// One run: what it does, to whom, and how far it is.
struct BulkRun {
    kind: BulkKind,
    git: Arc<Git>,
    ids: Vec<PathBuf>,
    cancel: CancelToken,
    results: HashMap<PathBuf, RepoOutcome>,
    running: HashSet<PathBuf>,
    queue: BulkQueue,
    started: usize,
    /// Tells the answers of this run from those of an older, cancelled one.
    generation: u64,
}

/// A finished run, for the Details dialog and Retry failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LastRun {
    pub kind: BulkKind,
    pub ids: Vec<PathBuf>,
    /// One entry per repository, in the order of `ids`.
    pub results: Vec<(PathBuf, RepoOutcome)>,
}

/// A run that was cancelled; the repositories whose job was running are
/// draining (see [`ProjectBulk::is_draining`]).
pub(crate) struct Cancelled {
    pub kind: BulkKind,
}

/// What recording a repository's outcome did to the run.
pub(crate) enum Finish {
    /// The answer belongs to a cancelled run: ignored.
    Stale,
    /// The answer of a job that was cancelled and has now really stopped.
    Drained,
    /// More repositories are left.
    More,
    Done(LastRun),
}

/// The state of bulk runs of one project window: at most one run at a time.
#[derive(Default)]
pub(crate) struct ProjectBulk {
    run: Option<BulkRun>,
    last: Option<LastRun>,
    cells: HashMap<PathBuf, CellState>,
    generation: u64,
    /// Repositories whose job was cancelled but whose git process has not
    /// stopped yet: they stay locked until the late answer arrives.
    draining: HashSet<PathBuf>,
}

impl Drop for ProjectBulk {
    /// A window that closes mid-run stops the jobs that were started.
    fn drop(&mut self) {
        if let Some(run) = &self.run {
            run.cancel.cancel();
        }
    }
}

impl ProjectBulk {
    pub(crate) fn is_busy(&self) -> bool {
        self.run.is_some()
    }

    /// A cancelled job of `path` has not stopped yet.
    pub(crate) fn is_draining(&self, path: &Path) -> bool {
        self.draining.contains(path)
    }

    /// A job of the run (or a cancelled one still stopping) works in `path`.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        self.draining.contains(path) || self.run.as_ref().is_some_and(|r| r.running.contains(path))
    }

    /// Starts a run over `ids` (the repositories' old states are forgotten).
    /// Returns the run's generation.
    pub(crate) fn begin(&mut self, kind: BulkKind, ids: Vec<PathBuf>, git: Arc<Git>) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        for id in &ids {
            self.cells.remove(id);
        }
        self.run = Some(BulkRun {
            kind,
            git,
            queue: BulkQueue::new(ids.clone(), MAX_PARALLEL),
            ids,
            cancel: CancelToken::new(),
            results: HashMap::new(),
            running: HashSet::new(),
            started: 0,
            generation: self.generation,
        });
        self.generation
    }

    pub(crate) fn kind(&self) -> Option<BulkKind> {
        self.run.as_ref().map(|run| run.kind)
    }

    /// The git the run was started with.
    pub(crate) fn git(&self) -> Option<Arc<Git>> {
        self.run.as_ref().map(|run| run.git.clone())
    }

    /// The token the run's jobs watch.
    pub(crate) fn cancel_token(&self) -> Option<CancelToken> {
        self.run.as_ref().map(|run| run.cancel.clone())
    }

    /// The next repository whose turn it is, marked as running.
    pub(crate) fn next_start(&mut self) -> Option<PathBuf> {
        let run = self.run.as_mut()?;
        let path = run.queue.start_next()?;
        run.running.insert(path.clone());
        run.started += 1;
        self.cells
            .insert(path.clone(), CellState::Running(run.kind));
        Some(path)
    }

    /// Records the outcome of `path` for the run `generation`.
    pub(crate) fn finish_repo(
        &mut self,
        generation: u64,
        path: &Path,
        outcome: RepoOutcome,
    ) -> Finish {
        let Some(run) = self.run.as_mut().filter(|run| run.generation == generation) else {
            // A cancelled job ended (its answer carries the old generation, so
            // it is never taken for the newer run's): the repository drains no
            // more. A newer run holding it is told apart by `holds`.
            if self.draining.remove(path) {
                return Finish::Drained;
            }
            return Finish::Stale;
        };
        if !run.running.remove(path) {
            return Finish::Stale;
        }
        run.queue.finish_one();
        self.cells
            .insert(path.to_path_buf(), CellState::Done(outcome.clone()));
        run.results.insert(path.to_path_buf(), outcome);
        if !run.queue.is_done() {
            return Finish::More;
        }
        let Some(run) = self.run.take() else {
            return Finish::Stale;
        };
        let results = run
            .ids
            .iter()
            .filter_map(|id| {
                run.results
                    .get(id)
                    .map(|outcome| (id.clone(), outcome.clone()))
            })
            .collect();
        let finished = LastRun {
            kind: run.kind,
            ids: run.ids,
            results,
        };
        self.last = Some(finished.clone());
        Finish::Done(finished)
    }

    /// Cancels the run: unstarted repositories never run, the running jobs
    /// are told to stop and their repositories end with no state.
    pub(crate) fn cancel(&mut self) -> Option<Cancelled> {
        let mut run = self.run.take()?;
        run.queue.cancel();
        run.cancel.cancel();
        for path in &run.running {
            self.cells.remove(path);
            self.draining.insert(path.clone());
        }
        Some(Cancelled { kind: run.kind })
    }

    pub(crate) fn last_run(&self) -> Option<&LastRun> {
        self.last.as_ref()
    }

    pub(crate) fn view(&self) -> BulkView {
        BulkView {
            active: self.run.as_ref().map(|run| ActiveRun {
                kind: run.kind,
                started: run.started,
                total: run.ids.len(),
                finished: run.results.len(),
            }),
            cells: self.cells.clone(),
        }
    }
}

/// The Fetch icon turning once per second, in `color`.
pub(crate) fn spinning_icon(
    id: impl Into<ElementId>,
    size: Pixels,
    color: Hsla,
) -> impl IntoElement {
    svg()
        .path(IconName::Fetch.path())
        .w(size)
        .h(size)
        .text_color(color)
        .with_animation(
            id,
            Animation::new(Duration::from_secs(1)).repeat(),
            |this, delta| this.with_transformation(Transformation::rotate(percentage(delta))),
        )
}

/* ------------------------------ one repository ----------------------------- */

/// What reading a repository found: all the facts [`preflight`] and the
/// account lookup need.
pub(crate) struct Facts {
    head: Head,
    refs: Vec<Ref>,
    remotes: Vec<String>,
    targets: Vec<RemoteTargets>,
    /// The key of the repository in `Settings::remote_accounts`.
    repo_key: Option<String>,
}

/// Reads `path`'s HEAD, refs and remotes. Blocking: runs off the UI thread.
pub(crate) fn read_facts(git: Arc<Git>, path: &Path) -> Result<Facts, Error> {
    let repo = Repo::open(git, path)?;
    let head = repo.head()?;
    let refs = repo.refs()?;
    let remotes = repo.remotes()?;
    let mut targets = Vec::with_capacity(remotes.len());
    for name in &remotes {
        let Some(fetch_url) = repo.remote_url(name)? else {
            continue;
        };
        targets.push(RemoteTargets {
            name: name.clone(),
            fetch_url,
            push_urls: repo.remote_push_urls(name)?,
        });
    }
    let repo_key = git_core::common_dir(&repo)
        .map_err(|error| log::warn!("could not find the common git dir: {error}"))
        .ok()
        .map(|dir| dir.display().to_string());
    Ok(Facts {
        head,
        refs,
        remotes,
        targets,
        repo_key,
    })
}

impl Facts {
    /// The checked-out branch's ref.
    fn local_branch(&self) -> Option<&Ref> {
        let Head::Branch { name, .. } = &self.head else {
            return None;
        };
        self.refs
            .iter()
            .find(|r| r.kind == RefKind::LocalBranch && &r.name == name)
    }

    pub(crate) fn snapshot(&self, needs_account_choice: Option<String>) -> RepoSnapshot {
        let local = self.local_branch();
        RepoSnapshot {
            detached: matches!(self.head, Head::Detached(_)),
            has_upstream: local.is_some_and(|r| r.upstream.is_some()),
            upstream_gone: local.is_some_and(|r| r.upstream_gone),
            ahead: local.map_or(0, |r| r.ahead),
            behind: local.map_or(0, |r| r.behind),
            remotes: self.remotes.len(),
            busy: false,
            needs_account_choice,
        }
    }

    /// The accounts the job of `kind` may answer git's prompts with, from the
    /// remotes it contacts: the same lookup as a single-repository job.
    pub(crate) fn credentials(
        &self,
        kind: BulkKind,
        accounts: &[AccountRecord],
        remembered: &BTreeMap<String, BTreeMap<String, String>>,
    ) -> JobCredentials {
        let uses = network_ops::job_remote_uses(
            &kind.job(),
            Some(&self.head),
            Some(&self.refs),
            &self.remotes,
        );
        let remembered = self
            .repo_key
            .as_ref()
            .and_then(|key| remembered.get(key))
            .cloned()
            .unwrap_or_default();
        remote_accounts::job_credentials(accounts, &self.targets, &uses, &remembered)
    }
}

/// Everything the background worker needs to run one repository's job.
pub(crate) struct JobInput {
    pub git: Arc<Git>,
    pub path: PathBuf,
    pub kind: BulkKind,
    pub context: NetworkContext,
    pub asker: HostKeyAsker,
    /// Keeps the job's accounts registered until it ended.
    pub guard: Option<JobGuard>,
    pub cancel: CancelToken,
    /// Commits to push, for the result message.
    pub ahead: usize,
}

/// What to do with a repository once its facts are known.
pub(crate) enum Prepared {
    /// Skipped or finished without the network.
    Done(RepoOutcome),
    Run(Box<JobInput>),
}

/// Decides what happens to the repository at `path`: [`preflight`], then the
/// job's environment. The accounts are those of the settings; prompts that no
/// account answers carry `origin` (the repository's name and the window).
pub(crate) fn prepare(
    kind: BulkKind,
    facts: &Facts,
    git: Arc<Git>,
    path: PathBuf,
    origin: JobOrigin,
    cancel: CancelToken,
    cx: &App,
) -> Prepared {
    let (accounts, remembered) = match cx.try_global::<crate::AppSettings>() {
        Some(state) => (
            state.settings.accounts.clone(),
            state.settings.remote_accounts.clone(),
        ),
        None => Default::default(),
    };
    let credentials = facts.credentials(kind, &accounts, &remembered);
    let snapshot = facts.snapshot(credentials.choose.first().cloned());
    if let Some(outcome) = preflight(kind, &snapshot) {
        return Prepared::Done(outcome);
    }
    let (context, guard, asker) = match cx.try_global::<NetworkService>() {
        Some(service) => {
            let store = match crate::accounts::cached_store(cx) {
                Some(Ok(store)) => Some(store),
                _ => None,
            };
            let (context, guard) = service.job_context_for(
                JobAuth {
                    interactive: true,
                    accounts: credentials.accounts,
                    store,
                },
                origin.clone(),
            );
            (context, guard, service.host_keys(origin))
        }
        None => (NetworkContext::default(), None, HostKeyAsker::unavailable()),
    };
    Prepared::Run(Box::new(JobInput {
        git,
        path,
        kind,
        context,
        asker,
        guard,
        cancel,
        ahead: snapshot.ahead,
    }))
}

/// Runs the job of one repository and classifies the result. Blocking: runs
/// off the UI thread.
pub(crate) fn run_blocking(input: JobInput) -> RepoOutcome {
    let JobInput {
        git,
        path,
        kind,
        context,
        asker,
        guard: _guard,
        cancel,
        ahead,
    } = input;
    let repo = match Repo::open(git, &path) {
        Ok(repo) => repo,
        Err(error) => return classify(kind, &Err(error), None),
    };
    // Bulk Push never creates an upstream: the branch and its upstream are read
    // once, right here, and exactly that pair is pushed (so a branch that moved
    // on since the facts were read cannot get an upstream either).
    let mut push = None;
    if kind == BulkKind::Push {
        let tracked = network_ops::current_branch(&repo).and_then(|branch| {
            let upstream = network_ops::upstream(&repo, &branch)?;
            Ok((branch, upstream))
        });
        match tracked {
            Ok((branch, Some((remote, upstream_branch)))) => {
                push = Some(PushOptions {
                    remote: Some(remote),
                    refspec: Some(network_ops::branch_refspec(&branch, &upstream_branch)),
                    set_upstream: false,
                });
            }
            Ok((_, None)) => {
                return RepoOutcome::Skipped(ui::t!("projects.bulk.skip.no_upstream").to_string())
            }
            Err(error) => return classify(kind, &Err(error), None),
        }
    }
    let before = (kind == BulkKind::Pull)
        .then(|| head_target(&repo))
        .flatten();
    let result = match &push {
        Some(options) => {
            network_ops::push(&repo, options, &context, &asker, &cancel, |_progress| {})
        }
        None => kind
            .job()
            .run(&repo, &context, &asker, &cancel, |_progress| {}),
    };
    let commits = match kind {
        BulkKind::Fetch => None,
        BulkKind::Pull => result
            .as_ref()
            .ok()
            .and_then(|_| pulled_commits(&repo, before)),
        BulkKind::Push => Some(ahead),
    };
    classify(kind, &result, commits)
}

/// The commit HEAD's branch points at.
fn head_target(repo: &Repo) -> Option<git_core::Oid> {
    match repo.head().ok()? {
        Head::Branch { target, .. } => target,
        Head::Detached(oid) => Some(oid),
    }
}

/// How many commits a pull brought: those of the new HEAD that the old one
/// lacked. `None` when it cannot be told.
fn pulled_commits(repo: &Repo, before: Option<git_core::Oid>) -> Option<usize> {
    let after = head_target(repo)?;
    let Some(before) = before else {
        // An unborn branch: everything is new.
        return None;
    };
    if before == after {
        return Some(0);
    }
    repo.ahead_behind(&before.to_string(), &after.to_string())
        .ok()
        .map(|(new_commits, _)| new_commits)
}

#[cfg(test)]
mod tests {
    use git_core::network::{PushStatus, PushTargetOutcome};

    use super::*;
    use crate::test_support::{self, BareRemote, TempRepo};

    fn snapshot() -> RepoSnapshot {
        RepoSnapshot {
            has_upstream: true,
            remotes: 1,
            ahead: 2,
            ..RepoSnapshot::default()
        }
    }

    fn skipped_with(kind: BulkKind, snapshot: RepoSnapshot) -> String {
        match preflight(kind, &snapshot) {
            Some(RepoOutcome::Skipped(reason)) => reason,
            other => panic!("expected a skip, got {other:?}"),
        }
    }

    #[test]
    fn preflight_skips_a_busy_repository_first() {
        let busy = RepoSnapshot {
            busy: true,
            detached: true,
            ..snapshot()
        };
        for kind in [BulkKind::Fetch, BulkKind::Pull, BulkKind::Push] {
            assert_eq!(
                skipped_with(kind, busy.clone()),
                "Another operation is running"
            );
        }
    }

    #[test]
    fn preflight_skips_a_remote_that_needs_an_account_choice() {
        let choose = RepoSnapshot {
            needs_account_choice: Some("origin".to_owned()),
            ..snapshot()
        };
        for kind in [BulkKind::Fetch, BulkKind::Pull, BulkKind::Push] {
            assert_eq!(
                skipped_with(kind, choose.clone()),
                "Choose the account for origin in this repository first"
            );
        }
        // Nothing to do without the network: the choice is never asked for.
        let nothing = RepoSnapshot { ahead: 0, ..choose };
        assert!(matches!(
            preflight(BulkKind::Push, &nothing),
            Some(RepoOutcome::UpToDate(_))
        ));
    }

    #[test]
    fn preflight_fetch_needs_a_remote() {
        let none = RepoSnapshot {
            remotes: 0,
            ..snapshot()
        };
        assert_eq!(skipped_with(BulkKind::Fetch, none), "No remote configured");
        assert_eq!(preflight(BulkKind::Fetch, &snapshot()), None);
    }

    #[test]
    fn preflight_pull_needs_a_branch_with_a_live_upstream() {
        let detached = RepoSnapshot {
            detached: true,
            ..snapshot()
        };
        assert_eq!(skipped_with(BulkKind::Pull, detached), "Detached HEAD");
        let none = RepoSnapshot {
            has_upstream: false,
            ..snapshot()
        };
        assert_eq!(skipped_with(BulkKind::Pull, none), "No upstream branch");
        let gone = RepoSnapshot {
            upstream_gone: true,
            ..snapshot()
        };
        assert_eq!(
            skipped_with(BulkKind::Pull, gone),
            "Upstream branch is gone"
        );
        assert_eq!(preflight(BulkKind::Pull, &snapshot()), None);
    }

    #[test]
    fn preflight_push_never_creates_an_upstream_and_never_pushes_nothing() {
        let detached = RepoSnapshot {
            detached: true,
            ..snapshot()
        };
        assert_eq!(skipped_with(BulkKind::Push, detached), "Detached HEAD");
        let none = RepoSnapshot {
            has_upstream: false,
            ..snapshot()
        };
        assert_eq!(skipped_with(BulkKind::Push, none), "No upstream branch");
        let nothing = RepoSnapshot {
            ahead: 0,
            ..snapshot()
        };
        assert_eq!(
            preflight(BulkKind::Push, &nothing),
            Some(RepoOutcome::UpToDate("Nothing to push".to_owned()))
        );
        let diverged = RepoSnapshot {
            behind: 1,
            ..snapshot()
        };
        assert_eq!(
            skipped_with(BulkKind::Push, diverged),
            "Branches diverged: pull first"
        );
        assert_eq!(preflight(BulkKind::Push, &snapshot()), None);
    }

    fn outcome(changed: bool, lines: &[&str]) -> Result<NetworkOutcome, Error> {
        Ok(NetworkOutcome {
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            changed,
            targets: Vec::new(),
        })
    }

    fn git_error(command: &'static str, stderr: &str) -> Result<NetworkOutcome, Error> {
        Err(Error::Git {
            command,
            code: Some(1),
            stderr: stderr.to_owned(),
        })
    }

    #[test]
    fn classify_fetch_tells_changed_from_unchanged() {
        assert_eq!(
            classify(BulkKind::Fetch, &outcome(true, &[]), None),
            RepoOutcome::Ok("Fetched".to_owned())
        );
        assert_eq!(
            classify(BulkKind::Fetch, &outcome(false, &[]), None),
            RepoOutcome::UpToDate("Up to date".to_owned())
        );
    }

    #[test]
    fn classify_pull_counts_the_commits() {
        assert_eq!(
            classify(
                BulkKind::Pull,
                &outcome(false, &["Already up to date."]),
                None
            ),
            RepoOutcome::UpToDate("Up to date".to_owned())
        );
        assert_eq!(
            classify(BulkKind::Pull, &outcome(true, &[]), Some(4)),
            RepoOutcome::Ok("Pulled 4 commits".to_owned())
        );
        assert_eq!(
            classify(BulkKind::Pull, &outcome(true, &[]), Some(1)),
            RepoOutcome::Ok("Pulled 1 commit".to_owned())
        );
        assert_eq!(
            classify(BulkKind::Pull, &outcome(true, &[]), None),
            RepoOutcome::Ok("Pulled".to_owned())
        );
    }

    #[test]
    fn classify_failure_without_a_friendly_wording_shows_gits_own_cause() {
        let missing = git_error(
            "pull",
            "fatal: '/x/y.git' does not appear to be a git repository\nfatal: Could not read from remote repository.",
        );
        assert_eq!(
            classify(BulkKind::Pull, &missing, None),
            RepoOutcome::Failed("'/x/y.git' does not appear to be a git repository".to_owned())
        );
    }

    #[test]
    fn classify_pull_errors_that_leave_the_repository_alone_are_skips() {
        let overwrite = git_error(
            "pull",
            "error: Your local changes to the following files would be overwritten by merge:\n\ta.txt",
        );
        assert_eq!(
            classify(BulkKind::Pull, &overwrite, None),
            RepoOutcome::Skipped("Has local changes that the pull would overwrite".to_owned())
        );
        let diverged = git_error("pull", "fatal: Not possible to fast-forward, aborting.");
        assert_eq!(
            classify(BulkKind::Pull, &diverged, None),
            RepoOutcome::Skipped("Branches diverged: pull first".to_owned())
        );
        let diverging = git_error(
            "pull",
            "hint: You have divergent branches\nfatal: diverging",
        );
        assert!(matches!(
            classify(BulkKind::Pull, &diverging, None),
            RepoOutcome::Skipped(_)
        ));
    }

    #[test]
    fn classify_push_fails_when_any_target_failed() {
        let target = |result: Result<PushStatus, String>| PushTargetOutcome {
            url: "u".to_owned(),
            result,
            partial: false,
        };
        let mixed = Ok(NetworkOutcome {
            lines: Vec::new(),
            changed: true,
            targets: vec![
                target(Ok(PushStatus::Pushed { commits: Some(2) })),
                target(Err("remote: nope".to_owned())),
            ],
        });
        assert_eq!(
            classify(BulkKind::Push, &mixed, Some(2)),
            RepoOutcome::Failed("remote: nope".to_owned())
        );
        let all_ok = Ok(NetworkOutcome {
            lines: Vec::new(),
            changed: true,
            targets: vec![
                target(Ok(PushStatus::Pushed { commits: Some(2) })),
                target(Ok(PushStatus::UpToDate)),
            ],
        });
        assert_eq!(
            classify(BulkKind::Push, &all_ok, Some(2)),
            RepoOutcome::Ok("Pushed 2 commits".to_owned())
        );
        assert_eq!(
            classify(BulkKind::Push, &outcome(true, &[]), Some(1)),
            RepoOutcome::Ok("Pushed 1 commit".to_owned())
        );
    }

    #[test]
    fn classify_a_network_error_is_a_failure_with_the_friendly_text() {
        let error = git_error(
            "fetch",
            "fatal: unable to access 'https://x.test/': Could not resolve host: x.test",
        );
        match classify(BulkKind::Fetch, &error, None) {
            RepoOutcome::Failed(text) => {
                assert!(text.starts_with("Could not resolve the host"), "{text}");
                assert!(!text.contains('\n'));
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    fn rows(outcomes: Vec<RepoOutcome>) -> Vec<(SharedString, RepoOutcome)> {
        outcomes
            .into_iter()
            .enumerate()
            .map(|(index, outcome)| (SharedString::from(format!("repo{index}")), outcome))
            .collect()
    }

    #[test]
    fn the_summary_counts_and_words_the_toast() {
        let results = rows(vec![
            RepoOutcome::Ok("Pulled 4 commits".to_owned()),
            RepoOutcome::UpToDate("Up to date".to_owned()),
            RepoOutcome::UpToDate("Up to date".to_owned()),
            RepoOutcome::Skipped("No upstream branch".to_owned()),
            RepoOutcome::Failed("boom".to_owned()),
        ]);
        let summary = BulkSummary::of(results.iter().map(|(_, outcome)| outcome));
        assert_eq!(
            summary,
            BulkSummary {
                ok: 1,
                up_to_date: 2,
                skipped: 1,
                failed: 1,
                total: 5
            }
        );
        let toast = finish_toast(BulkKind::Pull, &results).expect("a toast");
        assert_eq!(
            toast.text,
            "Pulled 1 of 5 · 2 up to date · 1 skipped · 1 failed"
        );
        assert_eq!(toast.kind, ToastKind::Warn, "something failed");
        assert!(toast.details);

        let fine = rows(vec![
            RepoOutcome::Ok("Fetched".to_owned()),
            RepoOutcome::Skipped("No remote configured".to_owned()),
        ]);
        let toast = finish_toast(BulkKind::Fetch, &fine).expect("a toast");
        assert_eq!(
            toast.text,
            "Fetched 1 of 2 · 0 up to date · 1 skipped · 0 failed"
        );
        assert_eq!(toast.kind, ToastKind::Ok);
    }

    #[test]
    fn a_single_repository_gets_its_own_line_and_no_details() {
        let one = |outcome| finish_toast(BulkKind::Pull, &rows(vec![outcome])).unwrap();
        let ok = one(RepoOutcome::Ok("Pulled 2 commits".to_owned()));
        assert_eq!(ok.text, "repo0: Pulled 2 commits");
        assert_eq!((ok.kind, ok.details), (ToastKind::Ok, false));
        assert_eq!(
            one(RepoOutcome::Skipped("No upstream branch".to_owned())).kind,
            ToastKind::Warn
        );
        assert_eq!(
            one(RepoOutcome::Failed("boom".to_owned())).kind,
            ToastKind::Error
        );
        assert_eq!(finish_toast(BulkKind::Pull, &[]), None);
    }

    #[test]
    fn retry_failed_picks_only_the_failed_ones_in_order() {
        let results = vec![
            (PathBuf::from("/a"), RepoOutcome::Failed("x".to_owned())),
            (PathBuf::from("/b"), RepoOutcome::Ok("Fetched".to_owned())),
            (PathBuf::from("/c"), RepoOutcome::Skipped("y".to_owned())),
            (PathBuf::from("/d"), RepoOutcome::Failed("z".to_owned())),
        ];
        assert_eq!(
            retry_failed(&results),
            [PathBuf::from("/a"), PathBuf::from("/d")]
        );
    }

    #[test]
    fn the_queue_never_runs_more_than_four_and_starts_the_next_on_finish() {
        let ids: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("/r{n}"))).collect();
        let mut queue = BulkQueue::new(ids, MAX_PARALLEL);
        let started: Vec<PathBuf> = std::iter::from_fn(|| queue.start_next()).collect();
        assert_eq!(started.len(), 4, "four run, two wait");
        assert_eq!(started[3], PathBuf::from("/r3"));
        assert_eq!(queue.start_next(), None);
        queue.finish_one();
        assert_eq!(queue.start_next(), Some(PathBuf::from("/r4")));
        assert_eq!(queue.start_next(), None, "still four running");
        queue.finish_one();
        assert_eq!(queue.start_next(), Some(PathBuf::from("/r5")));
        assert_eq!(queue.start_next(), None);
        assert!(!queue.is_done());
        for _ in 0..4 {
            queue.finish_one();
        }
        assert!(queue.is_done());
    }

    #[test]
    fn cancelling_the_queue_leaves_the_unstarted_ones_unrun() {
        let ids: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("/r{n}"))).collect();
        let mut queue = BulkQueue::new(ids, MAX_PARALLEL);
        while queue.start_next().is_some() {}
        queue.cancel();
        queue.finish_one();
        assert_eq!(queue.start_next(), None);
    }

    #[test]
    fn a_run_ends_with_one_entry_per_repository_in_order() {
        let mut bulk = ProjectBulk::default();
        let ids: Vec<PathBuf> = (0..3).map(|n| PathBuf::from(format!("/r{n}"))).collect();
        let generation = bulk.begin(BulkKind::Pull, ids.clone(), test_support::git());
        let started: Vec<PathBuf> = std::iter::from_fn(|| bulk.next_start()).collect();
        assert_eq!(started, ids);
        assert!(bulk
            .view()
            .cells
            .values()
            .all(|c| matches!(c, CellState::Running(BulkKind::Pull))));
        // Finishing out of order still lists them in the run's order.
        for (index, id) in [(2, &ids[2]), (0, &ids[0])] {
            let outcome = RepoOutcome::UpToDate(format!("n{index}"));
            assert!(matches!(
                bulk.finish_repo(generation, id, outcome),
                Finish::More
            ));
        }
        let done = bulk.finish_repo(generation, &ids[1], RepoOutcome::Failed("x".to_owned()));
        let Finish::Done(last) = done else {
            panic!("the run is over")
        };
        assert_eq!(
            last.results
                .iter()
                .map(|(p, _)| p.clone())
                .collect::<Vec<_>>(),
            ids
        );
        assert!(!bulk.is_busy());
        assert_eq!(bulk.last_run(), Some(&last));
        // An answer that arrives later belongs to no run.
        assert!(matches!(
            bulk.finish_repo(generation, &ids[1], RepoOutcome::Ok("late".to_owned())),
            Finish::Stale
        ));
    }

    #[test]
    fn a_late_answer_before_the_newer_runs_skip_leaves_nothing_draining() {
        let mut bulk = ProjectBulk::default();
        let path = PathBuf::from("/r0");
        let old = bulk.begin(BulkKind::Fetch, vec![path.clone()], test_support::git());
        assert_eq!(bulk.next_start(), Some(path.clone()));
        bulk.cancel().expect("a run was going");
        let new = bulk.begin(BulkKind::Pull, vec![path.clone()], test_support::git());
        assert_eq!(bulk.next_start(), Some(path.clone()));
        assert!(matches!(
            bulk.finish_repo(old, &path, RepoOutcome::Ok("late".to_owned())),
            Finish::Drained
        ));
        assert!(!bulk.is_draining(&path));
        assert!(bulk.holds(&path), "the newer run still has it");
        let skipped = RepoOutcome::Skipped("busy".to_owned());
        assert!(matches!(
            bulk.finish_repo(new, &path, skipped),
            Finish::Done(_)
        ));
        assert!(!bulk.is_draining(&path) && !bulk.holds(&path));
    }

    #[test]
    fn a_draining_repository_stays_locked_through_a_newer_run() {
        let mut bulk = ProjectBulk::default();
        let ids: Vec<PathBuf> = (0..2).map(|n| PathBuf::from(format!("/r{n}"))).collect();
        let old = bulk.begin(BulkKind::Fetch, ids.clone(), test_support::git());
        while bulk.next_start().is_some() {}
        bulk.cancel().expect("a run was going");
        let new = bulk.begin(BulkKind::Pull, ids.clone(), test_support::git());
        assert!(bulk.is_draining(&ids[0]) && bulk.is_draining(&ids[1]));
        // The newer run skips one of them as busy.
        assert_eq!(bulk.next_start(), Some(ids[0].clone()));
        let skipped = RepoOutcome::Skipped("busy".to_owned());
        assert!(matches!(
            bulk.finish_repo(new, &ids[0], skipped),
            Finish::More
        ));
        assert!(bulk.is_draining(&ids[0]), "the old git process still runs");
        assert!(matches!(
            bulk.finish_repo(old, &ids[0], RepoOutcome::Ok("late".to_owned())),
            Finish::Drained
        ));
        assert!(!bulk.is_draining(&ids[0]));
    }

    #[test]
    fn cancelling_a_run_forgets_the_running_states() {
        let mut bulk = ProjectBulk::default();
        let ids: Vec<PathBuf> = (0..6).map(|n| PathBuf::from(format!("/r{n}"))).collect();
        let generation = bulk.begin(BulkKind::Fetch, ids.clone(), test_support::git());
        while bulk.next_start().is_some() {}
        let _ = bulk.finish_repo(generation, &ids[0], RepoOutcome::Ok("Fetched".to_owned()));
        let cancelled = bulk.cancel().expect("a run was going");
        assert_eq!(cancelled.kind, BulkKind::Fetch);
        assert_eq!(
            ids.iter().filter(|id| bulk.is_draining(id)).count(),
            3,
            "the running jobs drain"
        );
        let view = bulk.view();
        assert!(view.active.is_none());
        assert_eq!(
            view.cells.len(),
            1,
            "only the finished repository keeps a state"
        );
        assert!(
            bulk.holds(&ids[1]),
            "a cancelled job still holds its repository"
        );
        assert!(!bulk.holds(&ids[0]));
        assert!(matches!(
            bulk.finish_repo(generation, &ids[1], RepoOutcome::Ok("late".to_owned())),
            Finish::Drained
        ));
        assert!(!bulk.holds(&ids[1]));
        assert!(
            matches!(
                bulk.finish_repo(generation, &ids[1], RepoOutcome::Ok("late".to_owned())),
                Finish::Stale
            ),
            "an answer counts once"
        );
    }

    /// Reads, preflights and runs one repository like the session does, with
    /// a git that sees no user configuration.
    fn process(kind: BulkKind, path: &Path) -> RepoOutcome {
        let git = test_support::git();
        let facts = read_facts(git.clone(), path).expect("the repository reads");
        let snapshot = facts.snapshot(None);
        if let Some(outcome) = preflight(kind, &snapshot) {
            return outcome;
        }
        run_blocking(JobInput {
            git,
            path: path.to_path_buf(),
            kind,
            context: NetworkContext::with_env([
                ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
                ("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned()),
            ]),
            asker: HostKeyAsker::unavailable(),
            guard: None,
            cancel: CancelToken::new(),
            ahead: snapshot.ahead,
        })
    }

    #[gpui::test]
    fn a_prepared_job_names_its_repository_and_window(cx: &mut gpui::TestAppContext) {
        let (repo, _remote) = tracked("bulk-origin");
        let git = test_support::git();
        let facts = read_facts(git.clone(), repo.path()).expect("the repository reads");
        let origin = JobOrigin {
            repo: Some("api".to_owned()),
            window: Some(gpui::WindowId::from(7)),
        };
        cx.update(|cx| {
            cx.set_global(NetworkService::start());
            let prepared = prepare(
                BulkKind::Fetch,
                &facts,
                git,
                repo.path().to_path_buf(),
                origin.clone(),
                CancelToken::new(),
                cx,
            );
            let Prepared::Run(input) = prepared else {
                panic!("the fetch was not prepared");
            };
            assert!(input.guard.is_some());
            assert_eq!(input.asker.origin_for_test(), &origin);
            let origins = cx.global::<NetworkService>().origins_for_test();
            assert_eq!(origins, [origin]);
        });
    }

    /// A repository with one commit whose `main` tracks a bare remote.
    fn tracked(name: &str) -> (TempRepo, BareRemote) {
        let repo = TempRepo::new(name);
        repo.commit("a.txt", "one");
        let remote = BareRemote::new(name);
        repo.track(&remote);
        (repo, remote)
    }

    #[test]
    fn fetch_all_over_two_repositories_is_ok_then_up_to_date() {
        let (a, remote_a) = tracked("bulk-fetch-a");
        let (b, _remote_b) = tracked("bulk-fetch-b");
        // Somebody else pushes to A's remote only.
        remote_a.push_commit("other.txt", "from elsewhere");
        assert_eq!(
            process(BulkKind::Fetch, a.path()),
            RepoOutcome::Ok("Fetched".to_owned())
        );
        assert_eq!(
            process(BulkKind::Fetch, b.path()),
            RepoOutcome::UpToDate("Up to date".to_owned())
        );
        // Fetched again: nothing new.
        assert_eq!(
            process(BulkKind::Fetch, a.path()),
            RepoOutcome::UpToDate("Up to date".to_owned())
        );
    }

    #[test]
    fn pull_brings_the_commits_and_a_second_pull_is_up_to_date() {
        let (a, remote) = tracked("bulk-pull");
        remote.push_commit("two.txt", "two");
        remote.push_commit("three.txt", "three");
        a.run_git(&["fetch", "origin"]);
        assert_eq!(
            process(BulkKind::Pull, a.path()),
            RepoOutcome::Ok("Pulled 2 commits".to_owned())
        );
        assert_eq!(
            process(BulkKind::Pull, a.path()),
            RepoOutcome::UpToDate("Up to date".to_owned())
        );
    }

    #[test]
    fn a_pull_that_would_overwrite_local_changes_is_skipped() {
        let (a, remote) = tracked("bulk-overwrite");
        remote.push_commit("a.txt", "changed upstream");
        a.run_git(&["fetch", "origin"]);
        std::fs::write(a.path().join("a.txt"), "changed here").unwrap();
        assert_eq!(
            process(BulkKind::Pull, a.path()),
            RepoOutcome::Skipped("Has local changes that the pull would overwrite".to_owned())
        );
        assert_eq!(
            std::fs::read_to_string(a.path().join("a.txt")).unwrap(),
            "changed here",
            "a skipped repository is left exactly as it was"
        );
    }

    #[test]
    fn push_with_nothing_ahead_is_up_to_date_without_a_network_call() {
        let (a, remote) = tracked("bulk-nothing");
        // The remote is gone: a push would fail, so none may be tried.
        std::fs::remove_dir_all(remote.path()).unwrap();
        assert_eq!(
            process(BulkKind::Push, a.path()),
            RepoOutcome::UpToDate("Nothing to push".to_owned())
        );
    }

    #[test]
    fn push_sends_the_commits_ahead() {
        let (a, remote) = tracked("bulk-push");
        a.commit("b.txt", "two");
        a.commit("c.txt", "three");
        assert_eq!(
            process(BulkKind::Push, a.path()),
            RepoOutcome::Ok("Pushed 2 commits".to_owned())
        );
        assert_eq!(remote.run_git(&["rev-list", "--count", "main"]).trim(), "3");
    }

    #[test]
    fn push_pushes_the_tracked_pair_and_never_sets_an_upstream() {
        let (a, remote) = tracked("bulk-pair");
        // A second branch without an upstream: after switching to it the run
        // must skip it and leave the remote without that branch.
        a.run_git(&["checkout", "-q", "-b", "side"]);
        a.commit("s.txt", "side");
        assert_eq!(
            process(BulkKind::Push, a.path()),
            RepoOutcome::Skipped("No upstream branch".to_owned())
        );
        assert!(
            remote
                .run_git(&["branch", "--list", "side"])
                .trim()
                .is_empty(),
            "no branch was created on the remote"
        );
        let branches = a.run_git(&["branch", "-vv"]);
        let side = branches
            .lines()
            .find(|line| line.contains("side"))
            .expect("the branch is listed");
        assert!(
            !side.contains("[origin"),
            "no upstream was configured: {side}"
        );
    }

    #[test]
    fn push_never_creates_an_upstream() {
        let repo = TempRepo::new("bulk-no-upstream");
        repo.commit("a.txt", "one");
        let remote = BareRemote::new("bulk-no-upstream");
        repo.run_git(&["remote", "add", "origin", remote.path().to_str().unwrap()]);
        assert_eq!(
            process(BulkKind::Push, repo.path()),
            RepoOutcome::Skipped("No upstream branch".to_owned())
        );
        assert_eq!(remote.run_git(&["branch", "--list"]).trim(), "");
    }

    #[test]
    fn a_missing_remote_path_fails_with_the_git_error() {
        let (a, remote) = tracked("bulk-gone-remote");
        std::fs::remove_dir_all(remote.path()).unwrap();
        match process(BulkKind::Pull, a.path()) {
            RepoOutcome::Failed(text) => assert!(!text.is_empty() && !text.contains('\n')),
            other => panic!("expected a failure, got {other:?}"),
        }
    }
}
