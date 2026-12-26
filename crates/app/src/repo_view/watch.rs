//! Keeping the view current: the file watcher, the outside-change checks and
//! parking a view that is not shown.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui::{px, App, Context, Task, Window};

use git_core::{Git, Head, Oid, Repo};
use ui::metrics::FONT_MONO;

use super::{
    clamp_details, dock_default, fetch_due, resolve_dock, Cause, RefChange, RepositoryView,
};
use crate::hosting_status::{self, PrTrigger};
use crate::repo_watch::{
    GitLayout, Kinds, Mode as WatchMode, RepoWatcher, StartError, WatchSignal, OPERATION_MARKERS,
};
use crate::settings::{SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};
use crate::wake::{self, WakeReceiver};

/// What History and Changes show, as far as a project's status cares: HEAD
/// and refs read again, the commits loaded, the changed files counted.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ReloadStamp {
    meta_version: u64,
    commits: usize,
    history_loading: bool,
    dirty: usize,
    changes_loading: bool,
}

/// How long a project's repository stays active before its watcher starts.
const WATCH_SETTLE: Duration = Duration::from_millis(750);

/// What a parked or active view looks like to the project session's tests.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ParkState {
    pub active: bool,
    pub watch_root: bool,
    pub background_fetch: bool,
    pub ci_timer: bool,
    pub check_generation: u64,
}

/// Signals arriving within this window are merged into one reload.
pub(super) const WATCH_FLUSH: Duration = Duration::from_millis(200);
/// Work-tree file changes re-read Changes at most this often.
const WATCH_CHANGES_MIN: Duration = Duration::from_secs(1);

/// What a requested external-change check does right now.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CheckStart {
    /// The app is itself changing refs or talking to a remote: check once that job ends.
    Skip,
    /// A re-baseline is being read: wait for it and compare against its result.
    Defer,
    Run,
}

pub(super) fn check_start(app_busy: bool, baseline_in_flight: bool) -> CheckStart {
    if app_busy {
        CheckStart::Skip
    } else if baseline_in_flight {
        CheckStart::Defer
    } else {
        CheckStart::Run
    }
}

/// Quiet reads owed to the views by a resume or a window activation. They wait for
/// the check for outside changes, so that what its reload covers is not read twice.
/// Kept on the view: a discarded or repeated check must not lose them.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CatchUp {
    /// The worktrees and the sidebar lists.
    lists: bool,
    /// The Changes status.
    status: bool,
}

/// What to do with a finished check, given the generations of checks and re-baselines when
/// it started and now.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CheckOutcome {
    /// A newer check superseded it.
    Discard,
    /// A re-baseline began meanwhile: this read may hold the app's own change, so ask again
    /// once the new baseline is recorded.
    Rerun,
    Apply,
}

pub(super) fn check_outcome(
    check_started: u64,
    check_now: u64,
    baseline_started: u64,
    baseline_now: u64,
) -> CheckOutcome {
    if check_started != check_now {
        CheckOutcome::Discard
    } else if baseline_started != baseline_now {
        CheckOutcome::Rerun
    } else {
        CheckOutcome::Apply
    }
}

impl RepositoryView {
    /// The window became active: besides the hosting and CI state, pick up
    /// whatever changed in the repository while the user was in a terminal or
    /// another tool. The file watcher normally reports those changes already;
    /// this focus check is the fallback for where it cannot (watch limit, a
    /// network file system, a failed start).
    pub(super) fn on_window_activated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A parked view of a project window does no background work: it
        // catches up when it is resumed.
        if !self.active {
            return;
        }
        self.hosting_sync(PrTrigger::Focus, cx);
        self.ensure_ci_timer(window, cx);
        let now = Instant::now();
        // A busy Changes view re-reads the status itself; don't spend the interval on it.
        if !self.changes.read(cx).is_busy()
            && fetch_due(self.last_quiet_changes, now, QUIET_CHANGES_MIN)
        {
            self.last_quiet_changes = Some(now);
            self.catch_up.status = true;
        }
        self.check_external_changes(cx);
        self.fetch_on_activation(cx);
    }

    /// Counts a reload of History or Changes that changed something visible.
    pub(super) fn note_reload(&mut self, cx: &App) {
        let history = self.history.read(cx);
        let changes = self.changes.read(cx);
        let stamp = ReloadStamp {
            meta_version: history.meta_version(),
            commits: history.commit_count(),
            history_loading: history.is_loading(),
            dirty: changes.dirty_count(),
            changes_loading: changes.is_loading(),
        };
        if self.reload_stamp != Some(stamp) {
            self.reload_stamp = Some(stamp);
            self.reloads += 1;
        }
    }

    /// Starts the wait after which the file watcher may start (a newer call
    /// restarts it, and [`Self::park`] cancels it).
    pub(super) fn schedule_watcher(&mut self, cx: &mut Context<Self>) {
        self.watch_settled = false;
        self.watch_settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WATCH_SETTLE).await;
            this.update(cx, |view, cx| {
                // Let the task finish; dropping the handle would cancel it midway.
                if let Some(task) = view.watch_settle.take() {
                    task.detach();
                }
                if !view.active {
                    return;
                }
                view.watch_settled = true;
                // Before the history reported the real root the observer
                // starts the watcher itself.
                let root = view.history.read(cx).root().map(Path::to_path_buf);
                if let Some(root) = root {
                    view.ensure_watcher(root, cx);
                }
            })
            .ok();
        }));
    }

    /// The project window shows another repository: stops everything this
    /// view does in the background. Network jobs, ref operations, log
    /// streaming and the graph writer keep running, so their outcome is not
    /// lost; their toasts then name the repository.
    pub(crate) fn park(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        self.active = false;
        self.watcher = None;
        self.watch_task = None;
        self.watch_root = None;
        self.watch_reduced = false;
        // A watcher start that is still in flight is dropped when it ends.
        self.watch_generation = self.watch_generation.wrapping_add(1);
        self.watch_settled = false;
        self.watch_settle = None;
        self.watch_flush = None;
        self.watch_changes_trailing = None;
        self.watch_pending = Kinds::NONE;
        // A tick that already runs may finish.
        self.background_fetch_task = None;
        self.ci_timer = None;
        self.ci_debounce = None;
        self.pr_popover = None;
        if let Some(open) = self
            .worktree_switcher
            .as_ref()
            .and_then(|weak| weak.upgrade())
        {
            open.update(cx, |switcher, cx| switcher.close(window, cx));
        }
        self.highlight_cache.clear();
        cx.notify();
    }

    /// The view is shown again: catches up on what happened while it was
    /// parked and restarts what [`Self::park`] stopped.
    pub(crate) fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active {
            return;
        }
        self.active = true;
        self.catch_up = CatchUp {
            lists: true,
            status: true,
        };
        self.check_external_changes(cx);
        self.start_background_fetch(cx);
        self.reapply_view_settings(window, cx);
        self.schedule_watcher(cx);
        cx.notify();
    }

    /// Re-reads the settings copied once in [`Self::new`], so a width or layout
    /// changed in another repository of the window does not jump back.
    fn reapply_view_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((sidebar_width, details_size, dock, diff_layout, mono_size)) =
            cx.try_global::<crate::AppSettings>().map(|state| {
                let settings = &state.settings;
                (
                    settings.sidebar_width,
                    settings.details_size,
                    settings.dock,
                    settings.diff_layout,
                    settings.mono_font_size,
                )
            })
        else {
            return;
        };
        self.sidebar_width = sidebar_width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX);
        self.dock = resolve_dock(dock, f32::from(window.viewport_size().width));
        self.details_size = details_size
            .map(|size| clamp_details(size, self.dock))
            .unwrap_or_else(|| dock_default(self.dock));
        self.diff_layout = diff_layout;
        self.mono_cell = window
            .text_system()
            .ch_advance(
                window.text_system().resolve_font(&gpui::font(FONT_MONO)),
                px(f32::from(mono_size)),
            )
            .unwrap_or(self.mono_cell);
    }

    /// Whether dropping this parked view loses nothing: no job whose outcome
    /// would vanish (network jobs have a token nothing can cancel) and no
    /// dialog or commit message draft with input in it.
    pub(crate) fn is_evictable(&self, cx: &App) -> bool {
        self.network.is_none()
            && !self.ref_action_running
            && !self.background_fetch_running
            && !self.bulk_running
            && !self.changes.read(cx).is_busy()
            && self.ref_dialog.is_none()
            && self.merge_dialog.is_none()
            && self.pr_dialog.is_none()
            && self.account_modal.is_none()
            && !self.changes.read(cx).has_draft(cx)
    }

    /// Reads the repository's fingerprint off the UI thread and reloads the
    /// parts [`decide_reload`] names when it differs from the last known one.
    /// While the app itself is changing refs or talking to a remote the check
    /// waits for the job to end (see [`Self::job_finished`]). While a
    /// re-baseline is still being read the check waits for it, so the app's own
    /// change is not mistaken for an outside one. Only one read runs at a time:
    /// any number of calls during it make exactly one more check after it.
    ///
    /// The reads in [`Self::catch_up`] start after the check, or at once when it
    /// cannot run.
    pub(super) fn check_external_changes(&mut self, cx: &mut Context<Self>) {
        let app_busy = self.ref_action_running
            || self.network.is_some()
            || self.background_fetch_running
            || self.bulk_running;
        match check_start(app_busy, self.baseline_in_flight) {
            CheckStart::Skip => {
                self.check_wanted = true;
                self.start_catch_up(cx);
                return;
            }
            CheckStart::Defer => {
                self.check_wanted = true;
                return;
            }
            CheckStart::Run => {}
        }
        let Ok(git) = self.git.clone() else {
            self.start_catch_up(cx);
            return;
        };
        if self.check_reading {
            self.check_again = true;
            return;
        }
        self.check_reading = true;
        #[cfg(test)]
        {
            self.check_reads += 1;
        }
        self.check_generation = self.check_generation.wrapping_add(1);
        let generation = self.check_generation;
        let baseline_generation = self.fingerprint_generation;
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let new = cx
                .background_executor()
                .spawn(async move { read_fingerprint(git, &root) })
                .await;
            this.update(cx, |view, cx| {
                view.check_reading = false;
                let again = std::mem::take(&mut view.check_again);
                let asked_again = match new {
                    Some(new) => view.apply_check(new, generation, baseline_generation, again, cx),
                    None => {
                        if !again {
                            view.start_catch_up(cx);
                        }
                        false
                    }
                };
                if again && !asked_again {
                    view.check_external_changes(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Handles the fingerprint a check read, given the generations when it
    /// started. `repeats` says that another check follows this one. Returns
    /// whether it has asked for another check itself.
    pub(super) fn apply_check(
        &mut self,
        new: Fingerprint,
        generation: u64,
        baseline_generation: u64,
        repeats: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        match check_outcome(
            generation,
            self.check_generation,
            baseline_generation,
            self.fingerprint_generation,
        ) {
            CheckOutcome::Discard => return false,
            CheckOutcome::Rerun => {
                // A re-baseline began while this was read: the baseline it will
                // record is the one to compare with, so ask again after it.
                self.check_wanted = true;
                if !self.baseline_in_flight {
                    self.check_wanted = false;
                    self.check_external_changes(cx);
                }
                return true;
            }
            CheckOutcome::Apply => {}
        }
        let decision = decide_reload(self.fingerprint.as_ref(), &new);
        self.fingerprint = Some(new);
        if let Some(change) = decision.refs {
            // The Changes status is re-read quietly below, not through
            // the `Loading` state the in-app paths use.
            self.after_ref_change_with(change, false, Cause::Outside, cx);
        }
        if decision.changes {
            self.changes
                .update(cx, |changes, cx| changes.refresh_quiet(cx));
        }
        self.catch_up.lists &= decision.refs.is_none();
        self.catch_up.status &= !decision.changes;
        if !repeats {
            self.start_catch_up(cx);
        }
        false
    }

    /// Starts the reads still owed. A parked view keeps them: [`Self::resume`]
    /// asks for all of them again.
    fn start_catch_up(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let owed = std::mem::take(&mut self.catch_up);
        if owed.lists {
            self.worktrees_model
                .update(cx, |worktrees, cx| worktrees.reload_quiet(cx));
            // Re-reads the sidebar lists and remotes and runs the hosting sync.
            self.refresh_quiet_with(hosting_status::INTERNAL_RELOAD, cx);
        }
        if owed.status {
            self.changes
                .update(cx, |changes, cx| changes.refresh_quiet(cx));
        }
    }

    /// Starts the file watcher for `root` once per root (never in tests: the
    /// wiring is tested by calling [`Self::on_watch_signal`] directly).
    pub(super) fn ensure_watcher(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        // The history observer calls this on every notify (also its 60 s
        // clock), so a parked or not yet settled view must stay out of it.
        if !self.active || !self.watch_settled || self.watch_root.as_ref() == Some(&root) {
            return;
        }
        self.watch_root = Some(root.clone());
        self.watch_reduced = false;
        self.start_watcher(root, WatchMode::Normal, cx);
    }

    /// Replaces the watcher and its channel. Starting walks directories, so it
    /// runs on the background executor; a start that is superseded meanwhile is
    /// dropped when it finishes.
    fn start_watcher(&mut self, root: PathBuf, mode: WatchMode, cx: &mut Context<Self>) {
        // Never in tests: the wiring is tested by calling `on_watch_signal`
        // directly. `watch_root` is still recorded by the caller.
        if cfg!(test) {
            return;
        }
        let Ok(git) = self.git.clone() else {
            return;
        };
        self.watcher = None;
        self.watch_generation = self.watch_generation.wrapping_add(1);
        let generation = self.watch_generation;
        let (tx, rx) = wake::channel::<WatchSignal>();
        let started = cx.background_executor().spawn(async move {
            let repo =
                Repo::open(git.clone(), &root).map_err(|e| StartError::Other(e.to_string()))?;
            // git-core has no logger of its own: route its recoverable-problem warnings here.
            git_core::set_warning_sink(|message| log::warn!("{message}"));
            // Scratch index copies a crashed run left behind (we are off the UI thread).
            let stale = repo.remove_stale_scratch_files();
            if stale > 0 {
                log::info!("removed {stale} stale scratch index file(s)");
            }
            let common =
                git_core::common_dir(&repo).map_err(|e| StartError::Other(e.to_string()))?;
            let layout = GitLayout::new(Some(repo.root()), repo.git_dir(), &common);
            let start = |mode| {
                let tx = tx.clone();
                RepoWatcher::start_in(&layout, mode, git.path(), move |signal| {
                    let _ = tx.send(signal);
                })
            };
            match start(mode) {
                // Out of OS watches: the work tree is left to the activation check.
                Err(StartError::Limit) if mode == WatchMode::Normal => {
                    log::warn!("file watcher hit the OS watch limit, watching git folders only");
                    start(WatchMode::Reduced)
                }
                other => other,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = started.await;
            this.update(cx, |view, cx| {
                if generation != view.watch_generation {
                    return;
                }
                match result {
                    Ok(watcher) => {
                        log::info!("file watcher started ({:?} mode)", watcher.mode());
                        let reduced = watcher.mode() == WatchMode::Reduced;
                        view.watcher = Some(watcher);
                        view.watcher_started(reduced, cx);
                    }
                    Err(error) => {
                        log::warn!("file watcher not started, relying on window focus: {error}");
                    }
                }
            })
            .ok();
        })
        .detach();
        // Every sender lives in the start future or the watcher's sink: once they are gone
        // (the start failed or the watcher was dropped) the drain ends.
        self.watch_task = Some(Self::drain_watch_signals(rx, cx));
    }

    /// Looks for outside changes once: starting takes a while in a large work
    /// tree, and what changed meanwhile has been reported by nobody.
    pub(super) fn watcher_started(&mut self, reduced: bool, cx: &mut Context<Self>) {
        self.watch_reduced = reduced;
        self.catch_up = CatchUp {
            lists: true,
            status: true,
        };
        self.check_external_changes(cx);
    }

    /// Hands the watcher's signals to [`Self::on_watch_signal`] as they arrive,
    /// until every sender or the view is gone.
    pub(super) fn drain_watch_signals(
        mut rx: WakeReceiver<WatchSignal>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Some(signals) = rx.recv_batch().await {
                let alive = this.update(cx, |view, cx| {
                    for signal in signals {
                        view.on_watch_signal(signal, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    /// Merges a watcher signal into the pending kinds and schedules the flush;
    /// a reported watch-limit overflow rebuilds the watcher in reduced mode.
    pub(super) fn on_watch_signal(&mut self, signal: WatchSignal, cx: &mut Context<Self>) {
        self.watch_pending |= signal.kinds;
        if signal.limit_hit && !self.watch_reduced {
            log::warn!("file watcher hit the OS watch limit, rebuilding in git-folders-only mode");
            self.watch_reduced = true;
            if let Some(root) = self.watch_root.clone() {
                self.start_watcher(root, WatchMode::Reduced, cx);
            }
        }
        self.retry_watch_flush(cx);
    }

    /// Schedules a flush of the pending kinds after [`WATCH_FLUSH`], unless one
    /// is already scheduled or nothing is pending. Also called when an
    /// operation that held the signals finishes.
    pub(super) fn retry_watch_flush(&mut self, cx: &mut Context<Self>) {
        if self.watch_pending.is_empty() || self.watch_flush.is_some() {
            return;
        }
        self.watch_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(WATCH_FLUSH).await;
            this.update(cx, |view, cx| {
                // Let the task finish; dropping the handle would cancel it midway.
                if let Some(task) = view.watch_flush.take() {
                    task.detach();
                }
                view.flush_watch(cx);
            })
            .ok();
        }));
    }

    /// Whether the app itself is changing the repository or the status.
    fn operation_running(&self, cx: &App) -> bool {
        self.ref_action_running
            || self.network.is_some()
            || self.background_fetch_running
            || self.bulk_running
            || self.changes.read(cx).is_busy()
    }

    /// Whether something is changing the repository or talking to a remote
    /// for it: a bulk run skips such a repository instead of starting a
    /// second job in it.
    pub(crate) fn network_busy(&self, cx: &App) -> bool {
        self.operation_running(cx)
    }

    #[cfg(test)]
    pub(crate) fn last_fetch_for_test(&self) -> Option<Instant> {
        self.last_fetch
    }

    /// Marks the repository as being worked on by the project's bulk run (or
    /// not any more, when the held watcher flush is retried).
    pub(crate) fn set_bulk_running(&mut self, running: bool, cx: &mut Context<Self>) {
        if self.bulk_running == running {
            return;
        }
        self.bulk_running = running;
        if !running {
            self.job_finished(cx);
        }
        cx.notify();
    }

    /// Ends a job of the app: releases the held watcher signals and runs the
    /// check asked for meanwhile, which the job itself may not do (it changed
    /// nothing, or failed). Called after the result was handled, so a follow-up
    /// job or a re-baseline is already visible to the check. A parked view keeps
    /// the request for [`Self::resume`].
    pub(super) fn job_finished(&mut self, cx: &mut Context<Self>) {
        self.retry_watch_flush(cx);
        if self.active && std::mem::take(&mut self.check_wanted) {
            self.check_external_changes(cx);
        }
    }

    /// Applies the pending kinds. Held (kept pending) while an operation runs:
    /// the code paths that finish one call [`Self::retry_watch_flush`], jobs
    /// through [`Self::job_finished`].
    pub(super) fn flush_watch(&mut self, cx: &mut Context<Self>) {
        if self.operation_running(cx) {
            return;
        }
        let kinds = std::mem::take(&mut self.watch_pending);
        if kinds.is_empty() {
            return;
        }
        if kinds.contains(Kinds::RESCAN) {
            // The backend lost events: everything may have changed.
            self.after_ref_change_with(RefChange::History, true, Cause::Outside, cx);
            // The baseline stays the old one: at worst the next check reloads
            // once more, while a new one could already hold an unseen change.
            return;
        }
        if kinds.intersects(Kinds::STASH | Kinds::CONFIG) {
            self.refresh_quiet_with(hosting_status::INTERNAL_RELOAD, cx);
        }
        if kinds.intersects(Kinds::WORKTREES) {
            self.worktrees_model
                .update(cx, |worktrees, cx| worktrees.reload_quiet(cx));
        }
        if kinds.intersects(Kinds::HEAD | Kinds::REFS | Kinds::OPERATION) {
            // The fingerprint says whether anything the views show really changed.
            self.check_external_changes(cx);
        }
        if kinds.intersects(Kinds::INDEX) {
            // Straight to Changes: the fingerprint's coarse (mtime, length) index stamp must
            // not veto a staging change (it stays the focus fallback's tool). The refresh
            // drops a status equal to the shown one, so the app's own staging costs a read.
            self.changes
                .update(cx, |changes, cx| changes.refresh_quiet(cx));
        }
        if kinds.intersects(Kinds::WORKTREE_FILES) {
            self.refresh_changes_for_files(cx);
        }
    }

    /// Quiet Changes refresh for work-tree file changes: at most once per
    /// [`WATCH_CHANGES_MIN`], with one trailing refresh for a throttled burst.
    fn refresh_changes_for_files(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        if fetch_due(self.last_watch_changes, now, WATCH_CHANGES_MIN) {
            self.last_watch_changes = Some(now);
            self.changes
                .update(cx, |changes, cx| changes.refresh_quiet(cx));
            return;
        }
        if self.watch_changes_trailing.is_some() {
            return;
        }
        let wait = self.last_watch_changes.map_or(Duration::ZERO, |last| {
            WATCH_CHANGES_MIN.saturating_sub(now.duration_since(last))
        });
        self.watch_changes_trailing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |view, cx| {
                if let Some(task) = view.watch_changes_trailing.take() {
                    task.detach();
                }
                view.watch_pending |= Kinds::WORKTREE_FILES;
                view.retry_watch_flush(cx);
            })
            .ok();
        }));
    }

    /// Records the repository's current state as the one the views show. Called
    /// after the app's own reloads, so what it just did is not mistaken for an
    /// outside change at the next check.
    pub(super) fn rebaseline_fingerprint(&mut self, cx: &mut Context<Self>) {
        let Ok(git) = self.git.clone() else {
            return;
        };
        self.fingerprint_generation = self.fingerprint_generation.wrapping_add(1);
        self.baseline_in_flight = true;
        let generation = self.fingerprint_generation;
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let new = cx
                .background_executor()
                .spawn(async move { read_fingerprint(git, &root) })
                .await;
            this.update(cx, |view, cx| {
                if generation != view.fingerprint_generation {
                    return;
                }
                if new.is_some() {
                    view.fingerprint = new;
                }
                view.baseline_in_flight = false;
                if std::mem::take(&mut view.check_wanted) {
                    view.check_external_changes(cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// The name and target of every ref, for "did the fetch change anything?".
pub(super) fn ref_snapshot(repo: &Repo) -> Vec<(String, Oid)> {
    repo.refs()
        .map(|refs| {
            refs.into_iter()
                .map(|reference| (reference.name, reference.target))
                .collect()
        })
        .unwrap_or_default()
}

/// Re-read Changes on window activation at most this often.
const QUIET_CHANGES_MIN: Duration = Duration::from_secs(2);

/// Everything cheap to read that tells the views are stale: HEAD, every ref,
/// the index's (mtime, length) and which operation files exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Fingerprint {
    pub(super) head: Option<Head>,
    pub(super) refs: Vec<(String, Oid)>,
    /// `None` when there is no index file (a fresh repository).
    pub(super) index: Option<(SystemTime, u64)>,
    pub(super) markers: u16,
}

/// Reads the fingerprint of the repository at `root`; `None` when it cannot be
/// opened. Runs `git for-each-ref` and `rev-parse`, so call it off the UI thread.
pub(super) fn read_fingerprint(git: Arc<Git>, root: &Path) -> Option<Fingerprint> {
    let repo = Repo::open(git, root).ok()?;
    let git_dir = repo.git_dir();
    let index = std::fs::metadata(git_dir.join("index"))
        .ok()
        .and_then(|meta| Some((meta.modified().ok()?, meta.len())));
    let markers = OPERATION_MARKERS
        .iter()
        .enumerate()
        .filter(|(_, name)| git_dir.join(name).exists())
        .fold(0u16, |bits, (bit, _)| bits | (1 << bit));
    Some(Fingerprint {
        head: repo.head().ok(),
        refs: ref_snapshot(&repo),
        index,
        markers,
    })
}

/// What to reload after comparing two fingerprints.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ReloadDecision {
    /// Reload HEAD/refs (and the history, for [`RefChange::History`]).
    pub(super) refs: Option<RefChange>,
    /// Re-read the Changes status.
    pub(super) changes: bool,
}

/// Decides what an outside change requires. Without a previous fingerprint
/// there is nothing to compare: the new one becomes the baseline.
pub(super) fn decide_reload(old: Option<&Fingerprint>, new: &Fingerprint) -> ReloadDecision {
    let Some(old) = old.filter(|old| *old != new) else {
        return ReloadDecision::default();
    };
    let refs_moved = old.refs != new.refs;
    let head_or_operation = old.head != new.head || old.markers != new.markers;
    ReloadDecision {
        refs: if refs_moved {
            // A ref was added, removed or moved: commits may have changed.
            Some(RefChange::History)
        } else if head_or_operation {
            // e.g. a checkout of an existing branch: only HEAD moved.
            Some(RefChange::RefsOnly)
        } else {
            None
        },
        changes: refs_moved || head_or_operation || old.index != new.index,
    }
}
