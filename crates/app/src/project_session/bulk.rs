//! The bulk run over the project's repositories: fetch, pull and push.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{Context, SharedString, Window};

use ui::{toast, ToastKind};

use crate::network_service::JobOrigin;
use crate::project_bulk::{self, BulkKind, Finish, Prepared, RepoOutcome};
use crate::project_panel::CallbackFn;
use crate::workspace::repo_name;

use super::ProjectSession;

impl ProjectSession {
    /// Starts a run over `ids` (`None`: every repository with a folder). Does
    /// nothing while a run goes.
    pub(super) fn start_bulk(
        &mut self,
        kind: BulkKind,
        ids: Option<Vec<PathBuf>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bulk.is_busy() {
            toast::show(
                ToastKind::Warn,
                ui::t!("projects.bulk.skip.busy"),
                window,
                cx,
            );
            return;
        }
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                toast::show(ToastKind::Error, error.to_string(), window, cx);
                return;
            }
        };
        let ids: Vec<PathBuf> = self
            .record
            .repos
            .iter()
            .map(|repo| repo.path.clone())
            .filter(|path| ids.as_ref().is_none_or(|ids| ids.contains(path)))
            .filter(|path| !self.repo_is_missing(path, cx))
            .collect();
        if ids.is_empty() {
            toast::show(
                ToastKind::Warn,
                ui::t!("projects.bulk.none_runnable", what = kind.noun()),
                window,
                cx,
            );
            return;
        }
        let generation = self.bulk.begin(kind, ids, git);
        self.pump_bulk(generation, window, cx);
    }

    /// Starts the repositories whose turn it is and tells the views.
    pub(super) fn pump_bulk(
        &mut self,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        while let Some(path) = self.bulk.next_start() {
            self.bulk_start_repo(path, generation, window, cx);
        }
        self.push_chrome(cx);
        cx.notify();
    }

    /// Works on one repository: reads it, decides whether anything is to be
    /// done, runs the job on the background executor and records the outcome.
    /// Its live view is marked busy meanwhile, so the watcher holds its flush.
    pub(super) fn bulk_start_repo(
        &mut self,
        path: PathBuf,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(kind), Some(git), Some(cancel)) =
            (self.bulk.kind(), self.bulk.git(), self.bulk.cancel_token())
        else {
            return;
        };
        let view = self.live(&path).map(|live| live.view.clone());
        // A cancelled job still stopping counts as busy: its view is locked.
        let busy = self.bulk.is_draining(&path)
            || view
                .as_ref()
                .is_some_and(|view| view.read(cx).network_busy(cx));
        if let Some(view) = &view {
            view.update(cx, |view, cx| view.set_bulk_running(true, cx));
        }
        let name = repo_name(&path);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = if busy {
                RepoOutcome::Skipped(ui::t!("projects.bulk.skip.busy").to_string())
            } else {
                let read = {
                    let (git, path) = (git.clone(), path.clone());
                    cx.background_executor()
                        .spawn(async move { project_bulk::read_facts(git, &path) })
                        .await
                };
                match read {
                    Err(error) => project_bulk::classify(kind, &Err(error), None),
                    Ok(facts) => {
                        let prepared = cx.update(|window, cx| {
                            let origin = JobOrigin {
                                repo: Some(name.to_string()),
                                window: Some(window.window_handle().window_id()),
                            };
                            project_bulk::prepare(
                                kind,
                                &facts,
                                git,
                                path.clone(),
                                origin,
                                cancel,
                                cx,
                            )
                        });
                        match prepared {
                            Ok(Prepared::Done(outcome)) => outcome,
                            Ok(Prepared::Run(input)) => {
                                cx.background_executor()
                                    .spawn(async move { project_bulk::run_blocking(*input) })
                                    .await
                            }
                            // The window is gone.
                            Err(_) => return,
                        }
                    }
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.bulk_repo_done(path, generation, outcome, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// A later job on `path` succeeded: its failed glyph goes.
    pub(super) fn clear_failure(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.failures.remove(path).is_some() {
            self.push_chrome(cx);
            cx.notify();
        }
    }

    /// A repository's job ended: records it, refreshes what it changed and
    /// either starts the next repositories or, with the last one, tells the
    /// user how the run went.
    pub(super) fn bulk_repo_done(
        &mut self,
        path: PathBuf,
        generation: u64,
        outcome: RepoOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = matches!(outcome, RepoOutcome::Ok(_));
        let reached_network = matches!(outcome, RepoOutcome::Ok(_) | RepoOutcome::UpToDate(_));
        let kind = self.bulk.kind();
        let recorded = outcome.clone();
        let finish = self.bulk.finish_repo(generation, &path, outcome);
        if matches!(finish, Finish::Drained) {
            // The cancelled job has really stopped: unlock the repository
            // and read what it may have moved.
            if let Some(view) = self.live(&path).map(|live| live.view.clone()) {
                let held = self.bulk.holds(&path);
                view.update(cx, |view, cx| {
                    view.set_bulk_running(held, cx);
                    view.reload_after_network(cx);
                });
            }
            self.refresh_status(vec![path], cx);
            self.push_chrome(cx);
            cx.notify();
            return;
        }
        if matches!(finish, Finish::Stale) {
            return;
        }
        match (recorded, kind) {
            (RepoOutcome::Failed(msg), Some(kind)) => {
                self.failures.insert(path.clone(), (kind, msg));
            }
            (RepoOutcome::Ok(_) | RepoOutcome::UpToDate(_), _) => {
                self.failures.remove(&path);
            }
            _ => {}
        }
        if let Some(view) = self.live(&path).map(|live| live.view.clone()) {
            // Still locked when a cancelled job of this repository stops later.
            let draining = self.bulk.is_draining(&path);
            let fetched = reached_network && matches!(kind, Some(BulkKind::Fetch | BulkKind::Pull));
            view.update(cx, |view, cx| {
                if fetched {
                    view.note_fetched();
                }
                view.set_bulk_running(draining, cx);
                if changed {
                    view.reload_after_network(cx);
                }
            });
        }
        self.refresh_status(vec![path], cx);
        match finish {
            Finish::More => self.pump_bulk(generation, window, cx),
            Finish::Done(last) => {
                self.push_chrome(cx);
                cx.notify();
                let rows: Vec<(SharedString, RepoOutcome)> = last
                    .results
                    .iter()
                    .map(|(path, outcome)| (repo_name(path), outcome.clone()))
                    .collect();
                self.show_bulk_result(last.kind, &rows, window, cx);
            }
            Finish::Stale | Finish::Drained => {}
        }
    }

    /// The toast that ends a run: one line for one repository, else the
    /// summary with a Details button.
    pub(super) fn show_bulk_result(
        &mut self,
        kind: BulkKind,
        rows: &[(SharedString, RepoOutcome)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = project_bulk::finish_toast(kind, rows) else {
            return;
        };
        if !result.details {
            toast::show(result.kind, result.text, window, cx);
            return;
        }
        let weak = cx.weak_entity();
        let body = ui::ToastBody {
            action: Some(ui::ToastAction::new(
                ui::t!("projects.bulk.details"),
                move |window, cx| {
                    weak.update(cx, |session, cx| session.open_bulk_details(window, cx))
                        .ok();
                },
            )),
            ..Default::default()
        };
        toast::show_with(result.kind, result.text, Some(body), window, cx);
    }

    /// Cancel: repositories not started never run, the running jobs are told
    /// to stop and their repositories end with no state.
    pub(super) fn cancel_bulk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cancelled) = self.bulk.cancel() else {
            return;
        };
        // The repositories stay locked (and unread) until their git process
        // has stopped: `bulk_repo_done` unlocks them on the late answer.
        toast::show(
            ToastKind::Info,
            ui::t!("projects.bulk.cancelled", what = cancelled.kind.noun()),
            window,
            cx,
        );
        self.push_chrome(cx);
        cx.notify();
    }

    /// The Details dialog of the last finished run.
    pub(super) fn open_bulk_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(last) = self.bulk.last_run().cloned() else {
            return;
        };
        let rows: Vec<(SharedString, RepoOutcome)> = last
            .results
            .iter()
            .map(|(path, outcome)| (repo_name(path), outcome.clone()))
            .collect();
        let failed = project_bulk::retry_failed(&last.results);
        let (weak, kind) = (cx.weak_entity(), last.kind);
        let retry: CallbackFn = Rc::new(move |window, cx| {
            ProjectSession::request_bulk(&weak, kind, Some(failed.clone()), window, cx);
        });
        crate::bulk_details_dialog::open(kind, rows, retry, window, cx);
    }
}
