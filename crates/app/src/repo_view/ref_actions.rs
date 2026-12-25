//! Acting on refs: checkout, the ref dialogs and the shared path that runs a
//! repository operation and reports its outcome.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, Context, SharedString, Window};

use git_core::{Error, Head, Oid, Repo};
use ui::toast;

use super::{RepositoryView, ViewMode};
use crate::error_dialog::{self, ErrorAction, KnownError};
use crate::hosting_status;
use crate::network_ops;
use crate::ref_dialog::{self, RefDialogContext, RefDialogKind};
use crate::ref_ops::{CommitCard, RefAction};

/// The stash message a switch saves the work tree under, so a failed restore
/// can name the stash that still holds the changes.
pub(super) const SWITCH_STASH: &str = "GitWarp: stashed before switching";

/// Runs `checkout` after stashing the work tree. A failed checkout pops the
/// stash again, restoring the staged/unstaged split where git can so the
/// user's changes are not hidden; if that pop fails too, the error says the
/// changes are still in the stash, by its message.
pub(super) fn stash_then_checkout<F>(
    repo: &git_core::Repo,
    checkout: F,
) -> git_core::Result<(ui::ToastKind, String)>
where
    F: FnOnce(&git_core::Repo) -> git_core::Result<(ui::ToastKind, String)>,
{
    if !repo.stash_save(Some(SWITCH_STASH))? {
        return checkout(repo);
    }
    match checkout(repo) {
        Ok(done) => Ok(done),
        Err(error) => match repo.stash_pop_keep_index(0) {
            Ok(()) => Err(error),
            Err(restore) => Err(Error::Git {
                command: "stash pop",
                code: None,
                stderr: format!(
                    "{error}\nThe switch failed and the changes could not be restored; they are \
                     still in the stash \"{SWITCH_STASH}\": {restore}"
                ),
            }),
        },
    }
}

/// What a finished ref operation changed in the repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RefChange {
    /// HEAD or the refs moved, but the commits reachable from `--all` are the
    /// same: re-read HEAD and the refs, not the log.
    RefsOnly,
    /// Commits may have appeared or disappeared: walk the history again.
    History,
}

/// Where a repository change came from. Reloads for outside changes are
/// quiet: they wait for a running read instead of superseding it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cause {
    App,
    Outside,
}

/// How much a ref dialog's operation can change. Checkout-like operations —
/// switching branches, detaching, creating a branch or tag at an existing
/// commit, renaming a branch — only move refs. Everything that can add or
/// remove commits (reset, delete, cherry-pick, revert, remote edits, stash
/// drops) keeps the full reload. Renaming a tag is left on the full reload
/// because tags can be the only ref that keeps a commit alive; the walk is
/// cheap enough there.
pub(super) fn ref_change_for_dialog(kind: &RefDialogKind) -> RefChange {
    match kind {
        RefDialogKind::CreateBranch { .. }
        | RefDialogKind::CreateTag { .. }
        | RefDialogKind::RenameBranch { .. } => RefChange::RefsOnly,
        RefDialogKind::RenameTag { .. }
        | RefDialogKind::Remote { .. }
        | RefDialogKind::Reset { .. }
        | RefDialogKind::DeleteBranch { .. }
        | RefDialogKind::DeleteTag { .. }
        | RefDialogKind::RemoveRemote { .. }
        | RefDialogKind::DropStash { .. }
        | RefDialogKind::CherryPick { .. }
        | RefDialogKind::Revert { .. }
        | RefDialogKind::RenameWorktree { .. } => RefChange::History,
    }
}

impl RepositoryView {
    /// Runs one history-row action.
    pub(super) fn handle_history_action(
        &mut self,
        action: RefAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            RefAction::CheckoutBranch(name) => {
                self.confirm_checkout_branch(name, window, cx);
            }
            RefAction::CheckoutCommit(card) => {
                let short = card.short.clone();
                self.confirm_checkout(
                    ui::t!("repo.checkout.title", name = short),
                    ui::t!("history.checkout_confirm.body_commit", name = short),
                    ui::t!("history.checkout_confirm.confirm_checkout"),
                    move |view, window, cx| {
                        view.checkout_guarded(
                            ui::t!("repo.checkout.title", name = short).to_string(),
                            move |repo| {
                                repo.checkout_detached(card.oid)?;
                                Ok((
                                    ui::ToastKind::Ok,
                                    ui::t!("repo.checkout.commit_done", name = short).to_string(),
                                ))
                            },
                            window,
                            cx,
                        );
                    },
                    window,
                    cx,
                );
            }
            other => {
                let kind = match other {
                    RefAction::CheckoutBranch(_) | RefAction::CheckoutCommit(_) => return,
                    RefAction::CreateBranch(card) => RefDialogKind::CreateBranch { card },
                    RefAction::CreateTag(card) => RefDialogKind::CreateTag { card },
                    RefAction::CherryPick(card) => RefDialogKind::CherryPick { card },
                    RefAction::Revert(card) => RefDialogKind::Revert { card },
                    RefAction::Reset(card) => RefDialogKind::Reset { card },
                };
                self.open_ref_dialog(kind, window, cx);
            }
        }
    }

    /// HEAD's commit, or `None` while the branch is unborn.
    pub(super) fn head_oid(&self, cx: &App) -> Option<Oid> {
        match self.history.read(cx).head()? {
            Head::Branch { target, .. } => *target,
            Head::Detached(oid) => Some(*oid),
        }
    }

    /// The commit card for a history row or a sidebar ref target.
    pub(super) fn card_for(&self, oid: Oid, cx: &Context<Self>) -> CommitCard {
        self.history.read(cx).card_for(oid)
    }

    /// The refs, remotes and HEAD a ref dialog needs.
    fn ref_dialog_context(
        &self,
        default_remote: Option<String>,
        cx: &Context<Self>,
    ) -> RefDialogContext {
        let (refs, head_oid, branch) = {
            let history = self.history.read(cx);
            let refs = history.refs().unwrap_or(&[]).to_vec();
            let head_oid = match history.head() {
                Some(Head::Branch { target, .. }) => *target,
                Some(Head::Detached(oid)) => Some(*oid),
                None => None,
            };
            let branch = match history.head() {
                Some(Head::Branch { name, .. }) => name.clone(),
                _ => "HEAD".to_owned(),
            };
            (refs, head_oid, branch)
        };
        let remotes = self
            .sidebar_extras
            .as_ref()
            .map(|extras| extras.remotes.clone())
            .unwrap_or_default();
        let signing_key = self
            .sidebar_extras
            .as_ref()
            .and_then(|extras| extras.signing_key.clone());
        let view = cx.entity();
        let network: crate::ref_dialog::NetworkAction = Rc::new(move |job, window, cx| {
            view.update(cx, |view, cx| view.start_network_job(job, window, cx));
        });
        let changes = self.changes.read(cx);
        let dirty = changes.dirty_count();
        RefDialogContext {
            root: self.root.clone(),
            git: self.git.clone(),
            refs,
            remotes,
            default_remote,
            network: Some(network),
            signing_key,
            head_oid,
            branch,
            dirty,
        }
    }

    pub(super) fn open_ref_dialog(
        &mut self,
        kind: RefDialogKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A second menu action while one dialog is still open replaces it
        // rather than stacking two modals.
        if let Some(previous) = self.ref_dialog.clone() {
            previous.update(cx, |dialog, cx| dialog.close(window, cx));
        }
        self.ref_dialog_generation = self.ref_dialog_generation.wrapping_add(1);
        // Only the Create tag dialog pushes to a remote.
        if !matches!(kind, RefDialogKind::CreateTag { .. }) {
            self.show_ref_dialog(kind, None, window, cx);
            return;
        }
        let cached = self
            .sidebar_extras
            .as_ref()
            .and_then(|extras| network_ops::default_remote_of(&extras.remotes))
            .map(str::to_owned);
        if cached.is_some() {
            self.show_ref_dialog(kind, cached, window, cx);
            return;
        }
        let Ok(git) = self.git.clone() else {
            self.show_ref_dialog(kind, None, window, cx);
            return;
        };
        // The lists are not loaded yet, or are empty, as after a failed read:
        // ask git off the UI thread.
        let generation = self.ref_dialog_generation;
        let root = self.root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let remote = cx
                .background_executor()
                .spawn(async move {
                    Repo::open(git, &root)
                        .and_then(|repo| git_core::network::default_remote(&repo))
                        .unwrap_or_else(|error| {
                            log::warn!("could not read the default remote: {error}");
                            None
                        })
                })
                .await;
            this.update_in(cx, |view, window, cx| {
                // Dropped too if the user has opened something else meanwhile.
                if generation == view.ref_dialog_generation
                    && ui::overlay::layer_count(window, cx) == 0
                {
                    view.show_ref_dialog(kind, remote, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Builds and shows the dialog; `default_remote` is only for Create tag.
    fn show_ref_dialog(
        &mut self,
        kind: RefDialogKind,
        default_remote: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.ref_dialog_context(default_remote, cx);
        let change = ref_change_for_dialog(&kind);
        let view = cx.entity();
        // A removed remote must not leave its remembered account behind.
        let removed_remote = match &kind {
            RefDialogKind::RemoveRemote { name } => Some(name.clone()),
            _ => None,
        };
        let on_done = Rc::new(move |window: &mut Window, cx: &mut App| {
            view.update(cx, |view, cx| {
                if let (Some(name), Some(key)) = (&removed_remote, view.repo_key()) {
                    let name = name.clone();
                    crate::update_settings(cx, move |settings| settings.forget_remote(&key, &name));
                }
                // The dialog entity stays owned until the next one replaces
                // it: dropping it here would free the state that is running
                // this callback.
                view.after_ref_change(change, cx);
                window.refresh();
            });
        });
        let dialog = ref_dialog::open(kind, context, on_done, window, cx);
        self.ref_dialog = Some(dialog);
    }

    /// Opens the Merge dialog for `branch` (a local branch or `origin/x`).
    pub(super) fn open_merge_dialog(
        &mut self,
        branch: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Like the ref dialogs: a new dialog replaces one still open.
        if let Some(previous) = self.merge_dialog.take() {
            previous.update(cx, |dialog, cx| dialog.close(window, cx));
        }
        let head = match self.history.read(cx).head() {
            Some(Head::Branch { name, .. }) => name.clone(),
            // The menu disables Merge without a branch checked out.
            _ => return,
        };
        // Git refuses a merge while another operation is stopped; the menus
        // disable Merge then, so this is only a guard.
        if self.changes.read(cx).operation() != git_core::Operation::None {
            return;
        }
        let changes = self.changes.read(cx);
        let context = crate::merge_dialog::MergeDialogContext {
            root: self.root.clone(),
            git: self.git.clone(),
            branch,
            head,
            dirty: changes.dirty_count(),
        };
        let view = cx.entity();
        let dialog = crate::merge_dialog::open(
            context,
            move |done, window, cx| {
                view.update(cx, |view, cx| {
                    // A merge or fast-forward adds commits; a stop, a squash or
                    // a failure leaves HEAD where it was.
                    let change = if done.head_moved {
                        RefChange::History
                    } else {
                        RefChange::RefsOnly
                    };
                    // Switching to Changes reads its status itself; when the view
                    // is already there, `after_ref_change` has to.
                    let switching = done.show_changes && view.view != ViewMode::Changes;
                    view.after_ref_change_with(change, !switching, Cause::App, cx);
                    if done.show_changes {
                        view.show_changes(window, cx);
                    }
                    window.refresh();
                });
            },
            window,
            cx,
        );
        self.merge_dialog = Some(dialog);
    }

    /// Asks before a user-initiated checkout; `run` starts it once confirmed.
    /// Every user entry point (sidebar, ref menus, history rows, palette,
    /// branch switcher, pull request panel) goes through here, while internal
    /// follow-ups call `checkout_guarded` directly and stay silent.
    pub(super) fn confirm_checkout(
        &mut self,
        title: SharedString,
        body: SharedString,
        primary: SharedString,
        run: impl FnOnce(&mut RepositoryView, &mut Window, &mut Context<RepositoryView>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ref_action_running {
            return;
        }
        let view = cx.entity();
        let run = RefCell::new(Some(run));
        crate::confirm_dialog::open_neutral(
            title,
            body,
            primary,
            move |window, cx| {
                if let Some(run) = run.borrow_mut().take() {
                    view.update(cx, |view, cx| run(view, window, cx));
                }
            },
            window,
            cx,
        );
    }

    /// `checkout_branch` behind the confirmation. A branch that is already
    /// checked out skips it: the checkout changes nothing.
    pub(super) fn confirm_checkout_branch(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_head = matches!(
            self.history.read(cx).head(),
            Some(Head::Branch { name: head, .. }) if *head == name
        );
        if is_head {
            self.checkout_branch(name, window, cx);
            return;
        }
        self.confirm_checkout(
            ui::t!("repo.checkout.switch_title", name = name),
            ui::t!("history.checkout_confirm.body_branch", name = name),
            ui::t!("history.checkout_confirm.confirm_switch"),
            move |view, window, cx| view.checkout_branch(name, window, cx),
            window,
            cx,
        );
    }

    /// Checks out a local branch, asking first when the work tree is dirty.
    fn checkout_branch(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let label = name.clone();
        self.checkout_guarded(
            ui::t!("repo.checkout.switch_title", name = label).to_string(),
            move |repo| {
                repo.checkout_branch(&name)?;
                Ok((
                    ui::ToastKind::Ok,
                    ui::t!("repo.checkout.switch_done", name = label).to_string(),
                ))
            },
            window,
            cx,
        );
    }

    /// Runs a checkout at once when the work tree is clean. Otherwise asks
    /// whether to stash the changes, carry them along, or discard them.
    pub(super) fn checkout_guarded<F>(
        &mut self,
        title: String,
        checkout: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(&git_core::Repo) -> git_core::Result<(ui::ToastKind, String)>
            + Send
            + Clone
            + 'static,
    {
        if self.ref_action_running {
            return;
        }
        let dirty = {
            let changes = self.changes.read(cx);
            changes.dirty_count()
        };
        if dirty == 0 {
            self.run_checkout_action(checkout, window, cx);
            return;
        }
        let body = ui::i18n::t_count("repo.checkout.dirty_body", dirty as u64, &[]);
        let view = cx.entity();
        // Each button may fire, but only one does. `Rc` lets every closure
        // hold the checkout and the chosen one take it.
        let checkout = Rc::new(RefCell::new(Some(checkout)));
        let take = |checkout: &Rc<RefCell<Option<F>>>| {
            checkout.borrow_mut().take().expect("checkout runs once")
        };
        crate::checkout_dialog::open(
            title,
            body,
            {
                let view = view.clone();
                let checkout = checkout.clone();
                move |window, cx| {
                    let checkout = take(&checkout);
                    view.update(cx, |view, cx| {
                        view.run_ref_action(window, cx, move |repo| {
                            // An empty stash (nothing left to save) is fine:
                            // the switch still happens. The stash ref is
                            // excluded from the log (`--exclude=refs/stash`),
                            // so even this path only moves HEAD and refs.
                            stash_then_checkout(repo, checkout)
                        });
                    });
                }
            },
            {
                let view = view.clone();
                let checkout = checkout.clone();
                move |window, cx| {
                    let checkout = take(&checkout);
                    view.update(cx, |view, cx| {
                        view.run_checkout_action(checkout, window, cx)
                    });
                }
            },
            {
                let view = view.clone();
                let checkout = checkout.clone();
                move |window, cx| {
                    let checkout = take(&checkout);
                    view.update(cx, |view, cx| {
                        view.run_ref_action(window, cx, move |repo| {
                            repo.discard_all()?;
                            checkout(repo)
                        });
                    });
                }
            },
            window,
            cx,
        );
    }

    /// Runs a checkout and, when git refuses because local changes would be
    /// overwritten, offers to stash them and retry the same checkout.
    fn run_checkout_action<F>(&mut self, checkout: F, window: &mut Window, cx: &mut Context<Self>)
    where
        F: FnOnce(&git_core::Repo) -> git_core::Result<(ui::ToastKind, String)>
            + Send
            + Clone
            + 'static,
    {
        let retry = checkout.clone();
        self.run_repo_action_with(
            RefChange::RefsOnly,
            window,
            cx,
            checkout,
            move |view, error, window, cx| {
                let Some(known) = error_dialog::classify_git_error(&error) else {
                    view.show_git_error(error, window, cx);
                    return;
                };
                if !matches!(&known, KnownError::LocalChangesOverwritten) {
                    view.show_git_error(error, window, cx);
                    return;
                }
                let title = known.title();
                let explanation = known.explanation();
                let details = error_dialog::raw_output(&error);
                let entity = cx.entity();
                let actions = vec![ErrorAction::new(
                    ui::t!("dialogs.error.stash_and_switch"),
                    move |window, cx| {
                        entity.update(cx, |view, cx| {
                            let checkout = retry.clone();
                            view.run_ref_action(window, cx, move |repo| {
                                stash_then_checkout(repo, checkout)
                            });
                        });
                    },
                )];
                error_dialog::open(title, explanation, details, actions, window, cx);
            },
        );
    }

    /// Reloads everything a ref operation can have changed. A refs-only
    /// operation (a checkout, branch/tag creation, rename, upstream) leaves
    /// the rows in place; only a walk-changing one reloads the history.
    fn after_ref_change(&mut self, change: RefChange, cx: &mut Context<Self>) {
        self.after_ref_change_with(change, true, Cause::App, cx);
    }

    /// [`Self::after_ref_change`] that can skip re-reading the Changes status,
    /// for callers that have just applied a fresh one.
    pub(super) fn after_ref_change_with(
        &mut self,
        change: RefChange,
        refresh_changes: bool,
        cause: Cause,
        cx: &mut Context<Self>,
    ) {
        match change {
            RefChange::RefsOnly => {
                self.history
                    .update(cx, |history, cx| history.refresh_refs(cx));
            }
            RefChange::History => self.reload_history(cx),
        }
        if refresh_changes {
            self.changes.update(cx, |changes, cx| match cause {
                Cause::App => changes.refresh(cx),
                Cause::Outside => changes.refresh_outside(cx),
            });
        }
        match cause {
            Cause::App => {
                self.worktrees
                    .update(cx, |worktrees, cx| worktrees.refresh(cx));
                self.refresh_with(hosting_status::INTERNAL_RELOAD, cx);
            }
            Cause::Outside => {
                self.worktrees_model
                    .update(cx, |worktrees, cx| worktrees.reload_quiet(cx));
                self.refresh_quiet_with(hosting_status::INTERNAL_RELOAD, cx);
            }
        }
        // An outside change is no reason to take a new baseline: the one its
        // check read is older than the reload above, so whatever changes in the
        // meantime still differs from it.
        if cause == Cause::App {
            self.rebaseline_fingerprint(cx);
        }
        cx.notify();
    }

    /// Runs a repository mutation without a dialog, then reloads the views.
    pub(super) fn run_repo_action<F>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: F,
    ) where
        F: FnOnce(&git_core::Repo) -> git_core::Result<(ui::ToastKind, String)> + Send + 'static,
    {
        self.run_repo_action_with(
            RefChange::History,
            window,
            cx,
            action,
            |view, error, window, cx| {
                view.show_git_error(error, window, cx);
            },
        );
    }

    /// [`run_repo_action`] for an operation that only moves HEAD or the refs:
    /// the history keeps its rows and just re-reads its badges.
    pub(super) fn run_ref_action<F>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: F,
    ) where
        F: FnOnce(&git_core::Repo) -> git_core::Result<(ui::ToastKind, String)> + Send + 'static,
    {
        self.run_repo_action_with(
            RefChange::RefsOnly,
            window,
            cx,
            action,
            |view, error, window, cx| {
                view.show_git_error(error, window, cx);
            },
        );
    }

    /// [`run_repo_action`] with a caller-specific failure path, for operations
    /// that can offer a retry with a preparatory step.
    fn run_repo_action_with<F, E>(
        &mut self,
        change: RefChange,
        window: &mut Window,
        cx: &mut Context<Self>,
        action: F,
        on_error: E,
    ) where
        F: FnOnce(&git_core::Repo) -> git_core::Result<(ui::ToastKind, String)> + Send + 'static,
        E: FnOnce(&mut Self, Error, &mut Window, &mut Context<Self>) + 'static,
    {
        if self.ref_action_running {
            return;
        }
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                toast::show(ui::ToastKind::Error, error.to_string(), window, cx);
                return;
            }
        };
        self.ref_action_running = true;
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = git_core::Repo::open(git, &root)?;
                    action(&repo)
                })
                .await;
            this.update_in(cx, |view, window, cx| {
                view.ref_action_running = false;
                match result {
                    Ok((kind, notice)) => {
                        toast::show(kind, notice, window, cx);
                        view.after_ref_change(change, cx);
                    }
                    Err(error) => on_error(view, error, window, cx),
                }
                view.job_finished(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The failure path shared by repository actions: a known git failure
    /// opens a dialog with a remedy, everything else stays a toast.
    fn show_git_error(&mut self, error: Error, window: &mut Window, cx: &mut Context<Self>) {
        let Some(known) = error_dialog::classify_git_error(&error) else {
            toast::show(ui::ToastKind::Error, error.to_string(), window, cx);
            return;
        };
        let title = known.title();
        let explanation = known.explanation();
        let details = error_dialog::raw_output(&error);
        match known {
            KnownError::BranchInWorktree { path, .. } => {
                let model = self.worktrees_model.clone();
                let path = PathBuf::from(path);
                let actions = vec![ErrorAction::new(
                    ui::t!("dialogs.error.open_worktree"),
                    move |window, cx| {
                        model.update(cx, |model, cx| model.switch_to(&path, window, cx));
                    },
                )];
                error_dialog::open(title, explanation, details, actions, window, cx);
            }
            KnownError::PushRejected => {
                let view = cx.entity();
                let actions = vec![ErrorAction::new(
                    ui::t!("dialogs.error.pull_then_push"),
                    move |window, cx| {
                        view.update(cx, |view, cx| view.pull_then_push(window, cx));
                    },
                )];
                error_dialog::open(title, explanation, details, actions, window, cx);
            }
            KnownError::LocalChangesOverwritten | KnownError::PullNotFastForward => {
                error_dialog::open(title, explanation, details, Vec::new(), window, cx);
            }
        }
    }
}
