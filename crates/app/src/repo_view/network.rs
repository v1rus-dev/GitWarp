//! The view's network jobs: the background fetch, the toolbar's and the
//! sidebar's git calls to a remote, their progress and their results.
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use gpui::{App, Context, SharedString, Window};

use git_core::network::{FetchOptions, Progress};
use git_core::{Error, Head, Repo};
use ui::toast;

use super::watch::ref_snapshot;
use super::RepositoryView;
use crate::error_dialog::{self, ErrorAction, KnownError};
use crate::network_ops::{self, Job};
use crate::network_service::{JobOrigin, NetworkService};
use crate::remote_accounts;
use crate::settings_ui::account_dialog::{self, Open as AccountOpen};
use crate::settings_ui::accounts::open_picker;
use crate::stall;

/// What the status bar and the toolbar show while git is talking to a remote.
pub(super) struct NetworkActivity {
    pub(super) verb: SharedString,
    pub(super) detail: SharedString,
    pub(super) progress: Option<f32>,
}

/// What a job's result toasts need, known when it starts.
struct JobMeta {
    /// The accounts the job answered prompts with.
    used: Vec<remote_accounts::UsedAccount>,
    /// The remote's remembered account choice, for naming push targets.
    remembered: Option<String>,
    /// The branch or tag a push result names.
    subject: String,
}

/// What a background git network call needs besides the repository: the git
/// environment with the accounts' askpass, the guard that keeps them
/// registered and the SSH host-key asker.
pub(super) struct JobEnv {
    pub(super) context: git_core::network::NetworkContext,
    pub(super) guard: Option<crate::network_service::JobGuard>,
    pub(super) asker: crate::network_service::HostKeyAsker,
}

/// One event from the worker to the UI.
enum NetworkEvent {
    Progress(Progress),
    Done(Result<git_core::network::NetworkOutcome, Error>),
}

/// What the poll loop needs about the job it watches: the intent belongs to
/// this job instance and dies with it.
#[derive(Clone, Copy)]
struct NetworkRun<'a> {
    generation: u64,
    job: &'a Job,
    then_push: bool,
}

/// The first background fetch waits a little (for the history to load), so a
/// repository opened after a while away shows remote changes soon.
pub(super) const BACKGROUND_FETCH_FIRST: Duration = Duration::from_secs(3);
/// A background fetch that prints nothing for this long is cancelled. It is
/// this long because with two or more remotes git passes `--progress` on to
/// none of them and prints nothing for a remote until it is done: a shorter
/// limit would cut healthy downloads on every try.
pub(super) const BACKGROUND_FETCH_STALL_LIMIT: Duration = Duration::from_secs(10 * 60);
/// A fetch or pull the user started is cancelled after this long without
/// output: while it runs, outside changes are held and no other job starts. Git
/// is silent while it waits for an answer, up to 10 minutes for each prompt, so
/// this leaves time for a few of them in a row.
pub(super) const NETWORK_STALL_LIMIT: Duration = Duration::from_secs(30 * 60);
/// The error of a job that [`stall::watch`] cancelled: the user did not.
pub(super) fn stalled(error: Error) -> Error {
    match error {
        Error::Cancelled { command } => Error::Git {
            command,
            code: None,
            stderr: "operation timed out: git printed nothing for too long".to_owned(),
        },
        other => other,
    }
}

/// How long a view that is shown again waits for its first background fetch:
/// the time left of the interval since its last fetch, but never less than
/// [`BACKGROUND_FETCH_FIRST`]. A view that never fetched waits just that.
pub(super) fn first_fetch_delay(
    last: Option<Instant>,
    now: Instant,
    interval: Duration,
) -> Duration {
    match last {
        Some(last) => interval
            .saturating_sub(now.saturating_duration_since(last))
            .max(BACKGROUND_FETCH_FIRST),
        None => BACKGROUND_FETCH_FIRST,
    }
}
/// Window activation fetches at most this often.
const ACTIVATION_FETCH_MIN: Duration = Duration::from_secs(60);

/// How often the UI drains the job's progress channel.
pub(super) const NETWORK_POLL: Duration = Duration::from_millis(80);

/// Whether the settings ask for CI status. Read fresh, so a toggle takes
/// effect without waiting for the view to render.
pub(super) fn ci_status_enabled(cx: &App) -> bool {
    crate::read_settings(cx, |settings| settings.show_ci_status)
}

/// Whether the settings ask for the background fetch. Read fresh, so a toggle
/// in Settings applies to windows that are already open.
pub(super) fn background_fetch_enabled(cx: &App) -> bool {
    crate::read_settings(cx, |settings| settings.background_fetch)
}

/// Pause between background fetches, read fresh from the settings.
fn background_fetch_interval(cx: &App) -> Duration {
    let minutes = crate::read_settings(cx, |settings| settings.fetch_interval_minutes);
    Duration::from_secs(u64::from(minutes) * 60)
}

/// Whether something throttled is due: it has not run yet, or its last run began `min` ago or
/// more. Used for fetches and for the quiet Changes refreshes.
pub(super) fn fetch_due(last: Option<Instant>, now: Instant, min: Duration) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= min)
}

/// Whether a finished network job is followed by a push: only the pull that
/// "Pull, then push" started, never another job or a later pull.
pub(super) fn follow_with_push(job: &Job, then_push: bool) -> bool {
    then_push && matches!(job, Job::Pull)
}

/// Which failures open the error dialog, and whether it offers "Pull, then
/// push". Only a rejected push of the *checked-out branch* can be fixed that
/// way (the pull updates HEAD's branch): a rejected tag or remote-branch
/// delete has no branch to pull, and nor has a push of another branch.
pub(super) fn error_dialog_remedy(
    known: &KnownError,
    job: &Job,
    head: Option<&Head>,
) -> Option<bool> {
    match known {
        KnownError::PushRejected => Some(match job {
            Job::Push { branch } => branch.as_deref().is_none_or(
                |branch| matches!(head, Some(Head::Branch { name, .. }) if name == branch),
            ),
            _ => false,
        }),
        KnownError::PullNotFastForward if matches!(job, Job::Pull) => Some(false),
        _ => None,
    }
}

impl RepositoryView {
    /// Fetches on activation when the background fetch is on and the last
    /// fetch is at least [`ACTIVATION_FETCH_MIN`] old. Returns whether a fetch
    /// tick was attempted (the tick itself still skips while a job runs).
    pub(super) fn fetch_on_activation(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.active
            || !background_fetch_enabled(cx)
            || !fetch_due(self.last_fetch, Instant::now(), ACTIVATION_FETCH_MIN)
        {
            return false;
        }
        self.background_fetch_tick(cx);
        true
    }

    /// Starts the repeating, quiet fetch of every remote.
    pub(super) fn start_background_fetch(&mut self, cx: &mut Context<Self>) {
        let first_delay = first_fetch_delay(
            self.last_fetch,
            Instant::now(),
            background_fetch_interval(cx),
        );
        self.background_fetch_task = Some(cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                // The interval is read each round, so a change in Settings
                // applies without reopening the repository.
                let delay = if first {
                    first_delay
                } else {
                    match this.update(cx, |_, cx| background_fetch_interval(cx)) {
                        Ok(interval) => interval,
                        Err(_) => break,
                    }
                };
                first = false;
                cx.background_executor().timer(delay).await;
                if this
                    .update(cx, |view, cx| view.background_fetch_tick(cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// One background fetch, skipped while another network action runs.
    pub(super) fn background_fetch_tick(&mut self, cx: &mut Context<Self>) {
        if !self.active
            || !background_fetch_enabled(cx)
            || self.network.is_some()
            || self.bulk_running
            || self.background_fetch_running
        {
            return;
        }
        let Some(root) = self
            .history
            .read(cx)
            .root()
            .map(std::path::Path::to_path_buf)
        else {
            return;
        };
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(_) => return,
        };
        // Account hosts are answered from the keychain; a prompt for anything
        // else is cancelled (the fetch never opens a dialog), and a remote
        // that needs a choice is skipped.
        let (_, credentials) = self.job_credentials(&Job::Fetch(FetchOptions::default()), cx);
        let store = match crate::accounts::cached_store(cx) {
            Some(Ok(store)) => Some(store),
            _ => None,
        };
        let (context, guard) = match cx.try_global::<NetworkService>() {
            Some(service) => service.job_context(crate::network_service::JobAuth {
                interactive: false,
                accounts: credentials.accounts,
                store,
            }),
            None => Default::default(),
        };
        self.background_fetch_running = true;
        self.last_fetch = Some(Instant::now());
        let stall_limit = self.background_fetch_stall_limit;
        cx.spawn(async move |this, cx| {
            let changed = cx
                .background_executor()
                .spawn(async move {
                    let _guard = guard;
                    let repo = match Repo::open(git, &root) {
                        Ok(repo) => repo,
                        Err(error) => {
                            log::debug!("background fetch could not open the repository: {error}");
                            return false;
                        }
                    };
                    let before = ref_snapshot(&repo);
                    let cancel = git_core::network::CancelToken::new();
                    let output = stall::watch(stall_limit, cancel.clone());
                    let outcome = git_core::network::fetch(
                        &repo,
                        &FetchOptions {
                            remote: None,
                            tags: true,
                            prune: true,
                        },
                        &context,
                        &cancel,
                        move |_| {
                            // Fails only once the watchdog has given up.
                            let _ = output.send(());
                        },
                    );
                    match outcome {
                        Ok(_) => before != ref_snapshot(&repo),
                        Err(error) => {
                            log::debug!("background fetch failed: {error}");
                            false
                        }
                    }
                })
                .await;
            this.update(cx, |view, cx| {
                view.background_fetch_running = false;
                if changed {
                    view.reload_after_network(cx);
                }
                view.job_finished(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Turns the background fetch on or off and remembers it in the settings.
    pub(super) fn set_background_fetch(&mut self, enabled: bool, cx: &mut Context<Self>) {
        crate::update_settings(cx, |settings| settings.background_fetch = enabled);
        cx.notify();
    }

    /// Runs a network job in the background and paints its progress in the
    /// status bar. Only one runs at a time.
    pub(super) fn start_network_job(
        &mut self,
        job: Job,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_network_job_with(job, false, window, cx);
    }

    /// [`Self::start_network_job`] carrying the intent that belongs to this one
    /// job: `then_push` makes a successful pull push afterwards. It is passed
    /// with the job, so it cannot outlive it or fire on a later pull.
    pub(super) fn start_network_job_with(
        &mut self,
        job: Job,
        then_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.bulk_running {
            toast::show(
                ui::ToastKind::Warn,
                ui::t!("projects.bulk.skip.busy"),
                window,
                cx,
            );
            return;
        }
        if self.network.is_some() {
            if then_push {
                toast::show(ui::ToastKind::Warn, ui::t!("sidebar.prs.busy"), window, cx);
            }
            return;
        }
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                toast::show(ui::ToastKind::Error, error.to_string(), window, cx);
                return;
            }
        };
        let (uses, credentials) = self.job_credentials(&job, cx);
        // Several accounts fit a remote and none was chosen: ask first, then
        // start again (it asks about the next remote, if any).
        if let Some(remote) = credentials.choose.first() {
            self.pick_account_for_job(remote.clone(), job, then_push, window, cx);
            return;
        }
        let (accounts, remembered) = self.account_settings(cx);
        let meta = JobMeta {
            used: remote_accounts::used_accounts(&credentials, accounts),
            remembered: uses
                .first()
                .and_then(|u| remembered.get(&u.remote).cloned()),
            subject: self.job_subject(&job, cx),
        };
        let JobEnv {
            context,
            guard,
            asker,
        } = self.job_environment(credentials.accounts, cx);
        let root = self.root.clone();
        self.network_generation = self.network_generation.wrapping_add(1);
        let generation = self.network_generation;
        if matches!(job, Job::Fetch(_) | Job::Pull) {
            self.last_fetch = Some(Instant::now());
        }
        self.network = Some(NetworkActivity {
            verb: job.verb(),
            detail: ui::t!("repo.network.connecting"),
            progress: None,
        });
        cx.notify();

        let (tx, rx) = mpsc::channel();
        let worker_job = job.clone();
        // Only jobs that are safe to stop: a cut push leaves its result unknown.
        let stall_limit = matches!(
            job,
            Job::Fetch(_) | Job::Pull | Job::FetchPullRequest { .. }
        )
        .then_some(self.network_stall_limit);
        cx.background_executor()
            .spawn(async move {
                // The job's accounts stay registered until the job ended.
                let _guard = guard;
                let cancel = git_core::network::CancelToken::new();
                let output = stall_limit.map(|limit| stall::watch(limit, cancel.clone()));
                let mut result = Repo::open(git, &root).and_then(|repo| {
                    worker_job.run(&repo, &context, &asker, &cancel, |progress| {
                        if let Some(output) = &output {
                            // Fails only once the watchdog has given up.
                            let _ = output.send(());
                        }
                        let _ = tx.send(NetworkEvent::Progress(progress));
                    })
                });
                // Nobody else holds this token, so the user did not cancel.
                if cancel.is_cancelled() {
                    result = result.map_err(stalled);
                }
                let _ = tx.send(NetworkEvent::Done(result));
            })
            .detach();

        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(NETWORK_POLL).await;
            let run = NetworkRun {
                generation,
                job: &job,
                then_push,
            };
            let done = this
                .update_in(cx, |view, window, cx| {
                    view.poll_network(&rx, run, &meta, window, cx)
                })
                .unwrap_or(true);
            if done {
                break;
            }
        })
        .detach();
    }

    /// The environment of an interactive network call that may answer git's
    /// prompts with `accounts`; what they do not answer is asked in this
    /// view's window.
    pub(super) fn job_environment(
        &self,
        accounts: HashMap<
            crate::network_service::HostKey,
            crate::network_service::AccountCredential,
        >,
        cx: &App,
    ) -> JobEnv {
        match cx.try_global::<NetworkService>() {
            Some(service) => {
                let store = match crate::accounts::cached_store(cx) {
                    Some(Ok(store)) => Some(store),
                    _ => None,
                };
                let origin = JobOrigin {
                    repo: None,
                    window: Some(self.window_id),
                };
                let auth = crate::network_service::JobAuth {
                    interactive: true,
                    accounts,
                    store,
                };
                let (context, guard) = service.job_context_for(auth, origin.clone());
                JobEnv {
                    context,
                    guard,
                    asker: service.host_keys(origin),
                }
            }
            None => JobEnv {
                context: git_core::network::NetworkContext::default(),
                guard: None,
                asker: crate::network_service::HostKeyAsker::unavailable(),
            },
        }
    }

    /// Returns whether the job finished. `run.then_push` belongs to this job
    /// alone: only the pull started by "Pull, then push" pushes afterwards.
    fn poll_network(
        &mut self,
        rx: &Receiver<NetworkEvent>,
        run: NetworkRun<'_>,
        meta: &JobMeta,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if run.generation != self.network_generation {
            return true;
        }
        let mut finished = None;
        while let Ok(event) = rx.try_recv() {
            match event {
                NetworkEvent::Progress(progress) => {
                    if let Some(activity) = self.network.as_mut() {
                        if let Some(fraction) = progress.fraction() {
                            activity.progress = Some(fraction);
                        }
                        let text = progress.text.trim();
                        if !text.is_empty() {
                            activity.detail = text.to_owned().into();
                        }
                    }
                }
                NetworkEvent::Done(result) => finished = Some(result),
            }
        }
        if let Some(result) = finished {
            self.network = None;
            match result {
                Ok(outcome) if !outcome.targets.is_empty() => {
                    if outcome.targets.iter().all(|t| t.result.is_ok()) {
                        self.report_network_ok(window, cx);
                    }
                    self.show_push_result(&outcome, meta, window, cx);
                    if outcome.targets.iter().any(|t| t.result.is_ok()) {
                        self.reload_after_network(cx);
                    }
                }
                Ok(_) if matches!(run.job, Job::FetchPullRequest { .. }) => {
                    self.report_network_ok(window, cx);
                    self.reload_after_network(cx);
                    if let Job::FetchPullRequest { branch, number, .. } = run.job {
                        self.checkout_pr_branch(branch.clone(), *number, window, cx);
                    }
                }
                Ok(outcome) => {
                    self.report_network_ok(window, cx);
                    toast::show(
                        ui::ToastKind::Ok,
                        self.job_toast_text(run.job.done_message(&outcome)),
                        window,
                        cx,
                    );
                    self.reload_after_network(cx);
                    if follow_with_push(run.job, run.then_push) {
                        self.push_branch(window, cx);
                    }
                }
                Err(error) => {
                    self.show_job_error(&error, meta, run.job, window, cx);
                }
            }
            self.job_finished(cx);
            return true;
        }
        cx.notify();
        false
    }

    /// Tells the project that a network job of this repository succeeded (the
    /// project clears the repository's failed glyph; asked for, not done).
    fn report_network_ok(&self, window: &mut Window, cx: &mut App) {
        if let Some(chrome) = &self.project {
            (chrome.network_ok.clone())(self.root.clone(), window, cx);
        }
    }

    /// The remotes `job` contacts and the accounts git may answer with.
    fn job_credentials(
        &self,
        job: &Job,
        cx: &App,
    ) -> (
        Vec<remote_accounts::RemoteUse>,
        remote_accounts::JobCredentials,
    ) {
        let Some(extras) = self.sidebar_extras.as_ref() else {
            return Default::default();
        };
        let (accounts, remembered) = self.account_settings(cx);
        let history = self.history.read(cx);
        let uses =
            network_ops::job_remote_uses(job, history.head(), history.refs(), &extras.remotes);
        let credentials =
            remote_accounts::job_credentials(accounts, &extras.remote_targets, &uses, remembered);
        (uses, credentials)
    }

    /// What a push result names: the branch, the tag, or all tags.
    fn job_subject(&self, job: &Job, cx: &App) -> String {
        match job {
            Job::PushTag { tag, .. } => tag.clone(),
            Job::PushTags { .. } => ui::t!("network.push.subject_tags").to_string(),
            Job::DeleteRemoteBranch { branch, .. } => branch.clone(),
            Job::Push {
                branch: Some(branch),
            } => branch.clone(),
            _ => match self.history.read(cx).head() {
                Some(git_core::Head::Branch { name, .. }) => name.clone(),
                _ => String::new(),
            },
        }
    }

    /// Asks which account answers for `remote`, then starts `job` again with
    /// the same intent. Cancel starts nothing.
    fn pick_account_for_job(
        &mut self,
        remote: String,
        job: Job,
        then_push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (accounts, _) = self.account_settings(cx);
        let Some(resolution) = self.resolution_of(&remote, cx) else {
            return;
        };
        let target = std::iter::once(&resolution.fetch)
            .chain(resolution.pushes.iter())
            .find(|t| matches!(t.account, remote_accounts::UrlAccount::Choose(_)))
            .cloned();
        let Some(target) = target else {
            return;
        };
        let candidates: Vec<_> = target
            .matching
            .iter()
            .filter_map(|id| accounts.iter().find(|a| a.id == *id).cloned())
            .collect();
        let view = cx.entity();
        let name = remote.clone();
        let picker = open_picker(
            remote,
            target.host.clone(),
            candidates,
            None,
            std::rc::Rc::new(move |account, window, cx| {
                let job = job.clone();
                let name = name.clone();
                view.update(cx, |view, cx| {
                    if view.remember_account(&name, account, window, cx) {
                        view.start_network_job_with(job, then_push, window, cx);
                    }
                });
            }),
            window,
            cx,
        );
        let host = picker.read(cx).dialog_host.clone();
        self.keep_account_modal(picker.into_any(), &host, cx);
    }

    /// The account dialog on the token step of `id`.
    fn reconnect_account(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (accounts, _) = self.account_settings(cx);
        let Some(account) = accounts.iter().find(|a| a.id == id).cloned() else {
            return;
        };
        let dialog = account_dialog::open(AccountOpen::Reconnect(account), None, None, window, cx);
        let host = dialog.read(cx).host.clone();
        self.keep_account_modal(dialog.into_any(), &host, cx);
    }

    pub(super) fn reconnect_action(&self, id: String, cx: &mut Context<Self>) -> ui::ToastAction {
        let view = cx.entity();
        ui::ToastAction::new(ui::t!("network.push.reconnect"), move |window, cx| {
            let id = id.clone();
            view.update(cx, |view, cx| view.reconnect_account(&id, window, cx));
        })
    }

    /// The error toast of a failed job; a refused account token gets a
    /// Reconnect button.
    fn show_job_error(
        &mut self,
        error: &Error,
        meta: &JobMeta,
        job: &Job,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(known) = error_dialog::classify_git_error(error) {
            if let Some(offer_pull_then_push) =
                error_dialog_remedy(&known, job, self.history.read(cx).head())
            {
                let title = known.title();
                let explanation = known.explanation();
                let details = error_dialog::raw_output(error);
                let actions = if offer_pull_then_push {
                    let view = cx.entity();
                    vec![ErrorAction::new(
                        ui::t!("dialogs.error.pull_then_push"),
                        move |window, cx| {
                            view.update(cx, |view, cx| view.pull_then_push(window, cx));
                        },
                    )]
                } else {
                    Vec::new()
                };
                error_dialog::open(title, explanation, details, actions, window, cx);
                return;
            }
        }
        if network_ops::is_auth_error(error) {
            if let Some(account) = remote_accounts::failed_account(&meta.used, &error.to_string()) {
                let body = ui::ToastBody {
                    lines: Vec::new(),
                    action: Some(self.reconnect_action(account.account_id.clone(), cx)),
                    ..Default::default()
                };
                toast::show_with(
                    ui::ToastKind::Error,
                    ui::t!(
                        "network.toast.token_rejected",
                        host = account.host,
                        label = account.label
                    ),
                    Some(body),
                    window,
                    cx,
                );
                return;
            }
        }
        toast::show(
            ui::ToastKind::Error,
            self.job_toast_text(network_ops::friendly_error(error)),
            window,
            cx,
        );
    }

    /// The result of a push that went to each of several URLs.
    fn show_push_result(
        &mut self,
        outcome: &git_core::network::NetworkOutcome,
        meta: &JobMeta,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use git_core::network::PushStatus;
        let total = outcome.targets.len();
        let ok = outcome.targets.iter().filter(|t| t.result.is_ok()).count();
        let mut lines = Vec::with_capacity(total);
        for target in &outcome.targets {
            let (host, account) = remote_accounts::push_target_info(
                self.account_settings(cx).0,
                &target.url,
                meta.remembered.as_deref(),
            );
            let label = account
                .as_ref()
                .map_or_else(|| "\u{2014}".to_owned(), |(_, label)| label.clone());
            let text = format!("{host} \u{b7} {label}");
            lines.push(match &target.result {
                Ok(status) => ui::ToastLine {
                    ok: true,
                    text: text.into(),
                    detail: Some(match status {
                        PushStatus::Pushed { commits: Some(n) } => {
                            ui::i18n::t_count("network.push.commits", *n as u64, &[])
                        }
                        PushStatus::Pushed { commits: None } => ui::t!("network.push.pushed"),
                        PushStatus::NewBranch => ui::t!("network.push.new_branch"),
                        PushStatus::NewTag => ui::t!("network.push.new_tag"),
                        PushStatus::Deleted => ui::t!("network.push.deleted"),
                        PushStatus::UpToDate => ui::t!("network.push.up_to_date"),
                    }),
                    action: None,
                },
                Err(text_err) => {
                    let (reason, auth) = network_ops::target_failure(text_err);
                    // Some refs of the push went through, some were refused.
                    let reason = if target.partial {
                        ui::t!("network.push.partial", reason = reason).to_string()
                    } else {
                        reason
                    };
                    ui::ToastLine {
                        ok: false,
                        text: text.into(),
                        detail: Some(reason.into()),
                        action: account
                            .filter(|_| auth)
                            .map(|(id, _)| self.reconnect_action(id, cx)),
                    }
                }
            });
        }
        let (kind, title) = if ok == total {
            (
                ui::ToastKind::Ok,
                ui::i18n::t_count(
                    "network.push.title_all",
                    total as u64,
                    &[("subject", &meta.subject)],
                ),
            )
        } else {
            (
                ui::ToastKind::Error,
                ui::i18n::t_count(
                    "network.push.title_some",
                    total as u64,
                    &[("subject", &meta.subject), ("ok", &ok)],
                ),
            )
        };
        toast::show_with(
            kind,
            title,
            Some(ui::ToastBody {
                lines,
                action: None,
                ..Default::default()
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod account_modal_tests {
    use gpui::{KeyUpEvent, Keystroke};

    use crate::test_support::{git, open_workspace, seed_no_projects, TempRepo};

    #[gpui::test]
    fn a_closed_account_dialog_is_forgotten_and_released(cx: &mut gpui::TestAppContext) {
        seed_no_projects(cx);
        let repo = TempRepo::new("account-modal");
        repo.commit("a.txt", "one");
        let (mut cx, workspace) = open_workspace(git(), cx);
        let path = repo.path().to_path_buf();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_repository(path, window, cx)
            });
        });
        cx.run_until_parked();
        let view = cx
            .read(|cx| workspace.read(cx).repository_for_test())
            .expect("the repository is open");

        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                let kind = forge::ServiceKind::GitHub;
                view.open_add_account_for("origin".to_owned(), kind, window, cx);
            });
        });
        cx.run_until_parked();
        let dialog = view
            .read_with(&cx, |view, _| {
                view.account_modal.as_ref().map(gpui::AnyEntity::downgrade)
            })
            .expect("an open dialog");

        cx.simulate_keystrokes("escape");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("escape").expect("valid keystroke"),
        });
        cx.run_until_parked();

        assert!(view.read_with(&cx, |view, _| view.account_modal.is_none()));
        assert!(cx.update(|_, _| dialog.upgrade().is_none()));
    }
}
