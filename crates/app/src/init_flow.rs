//! The folder → repository flow shared by the "Open from folder" dialog and
//! the welcome screen's Initialize dialog.
//!
//! Both dialogs own a folder field and differ only in what the primary button
//! offers; the debounced probe, the status the banner and footer show, and
//! `git init` with its optional initial commit live here so the two cannot
//! drift apart.

use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, px, AnyElement, App, Context, IntoElement, ParentElement, SharedString, Styled, Window,
};

use git_core::{probe_folder, Error, ErrorClass, FolderProbe, Git, Repo};
use ui::metrics::{FONT_MONO, FS_BASE};
use ui::theme::ThemeColors;
use ui::BannerKind;

use crate::format::{display_path, format_count};
use crate::history_state::git_unavailable_message;
use crate::open_folder_project_dialog::{scan_repos, RepoScan};
use crate::workspace::repo_name;

/// The field's debounce: a probe starts this long after the last keystroke.
pub(crate) const PROBE_DEBOUNCE: Duration = Duration::from_millis(250);

/// Which dialog asks. The Open dialog offers to open an existing repository;
/// the welcome dialog offers to create one, so a folder that already belongs
/// to a repository has to be opened instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogKind {
    Open,
    Initialize,
}

/// The dialog's border state, before the labels and texts are looked up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StatusKind {
    Empty,
    Probing,
    Repo,
    Nested,
    Plain,
    /// A plain folder with git repositories inside (the Open dialog only):
    /// offered as a project instead of `git init`.
    ContainsRepos,
    Missing,
    Failed,
    /// Git itself is missing or too old; the folder is not to blame.
    GitUnavailable,
}

/// Everything the footer and the banner need for one status. `banner` is the
/// kind and title; the body text is built separately because it contains mono
/// spans and, for a plain folder, the initialize controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StatusSpec {
    pub kind: StatusKind,
    pub banner: Option<(BannerKind, SharedString)>,
    pub primary: SharedString,
    pub enabled: bool,
    pub hint: Option<SharedString>,
}

/// The outcome of a probe, with the message flattened for the banner and the
/// error's class kept for the "git is unavailable" case.
#[derive(Clone, Debug)]
pub(crate) struct ProbeError {
    pub message: SharedString,
    pub git_unavailable: bool,
}

impl ProbeError {
    pub fn from_error(error: &Error) -> Self {
        let git_unavailable = matches!(
            error.class(),
            ErrorClass::GitNotFound | ErrorClass::GitTooOld { .. }
        );
        let message = if git_unavailable {
            git_unavailable_message(error).unwrap_or_else(|| error.to_string())
        } else {
            error.to_string()
        };
        Self {
            message: message.into(),
            git_unavailable,
        }
    }
}

pub(crate) type ProbeResult = Result<FolderProbe, ProbeError>;

/// The status of a folder field with `text`, `probing` and `result`.
///
/// While a probe runs the previous banner stays (`result`), so typing does not
/// flash an empty dialog; only the primary button is disabled.
pub(crate) fn status_spec(
    dialog: DialogKind,
    field_empty: bool,
    probing: bool,
    result: Option<&ProbeResult>,
    contains: Option<usize>,
    branch_blank: bool,
) -> StatusSpec {
    if field_empty {
        return StatusSpec {
            kind: StatusKind::Empty,
            banner: None,
            primary: primary_label(dialog),
            enabled: false,
            hint: Some(ui::t!("welcome.init.hint.choose_folder")),
        };
    }
    let previous = |result: Option<&ProbeResult>| match result {
        Some(result) => result_spec(dialog, result, contains, branch_blank),
        None => StatusSpec {
            kind: StatusKind::Empty,
            banner: None,
            primary: primary_label(dialog),
            enabled: false,
            hint: None,
        },
    };
    if probing {
        let mut spec = previous(result);
        spec.kind = StatusKind::Probing;
        spec.enabled = false;
        spec.hint = Some(ui::t!("welcome.init.hint.checking"));
        return spec;
    }
    previous(result)
}

fn result_spec(
    dialog: DialogKind,
    result: &ProbeResult,
    contains: Option<usize>,
    branch_blank: bool,
) -> StatusSpec {
    match result {
        Ok(FolderProbe::Repo { .. }) => StatusSpec {
            kind: StatusKind::Repo,
            banner: Some(match dialog {
                DialogKind::Open => (BannerKind::Ok, ui::t!("welcome.init.banner.repo_found")),
                DialogKind::Initialize => {
                    (BannerKind::Warn, ui::t!("welcome.init.banner.already_repo"))
                }
            }),
            primary: ui::t!("welcome.init.open"),
            enabled: true,
            hint: None,
        },
        Ok(FolderProbe::Nested { .. }) => StatusSpec {
            kind: StatusKind::Nested,
            banner: Some(match dialog {
                DialogKind::Open => (BannerKind::Warn, ui::t!("welcome.init.banner.inside_repo")),
                DialogKind::Initialize => {
                    (BannerKind::Warn, ui::t!("welcome.init.banner.already_repo"))
                }
            }),
            primary: ui::t!("welcome.init.open"),
            enabled: true,
            hint: None,
        },
        Ok(FolderProbe::Plain) => match contains {
            Some(count) if dialog == DialogKind::Open => contains_spec(count),
            _ => plain_spec(dialog, branch_blank),
        },
        // `git init` creates the directory, so a missing folder is fine when
        // the dialog is there to create a repository.
        Ok(FolderProbe::Missing) if dialog == DialogKind::Initialize => {
            plain_spec(dialog, branch_blank)
        }
        Ok(FolderProbe::Missing) => StatusSpec {
            kind: StatusKind::Missing,
            banner: Some((BannerKind::Error, ui::t!("welcome.init.banner.missing"))),
            primary: ui::t!("welcome.init.open"),
            enabled: false,
            hint: Some(ui::t!("welcome.init.hint.choose_existing")),
        },
        Err(error) if error.git_unavailable => StatusSpec {
            kind: StatusKind::GitUnavailable,
            banner: Some((
                BannerKind::Error,
                ui::t!("welcome.init.banner.git_unavailable"),
            )),
            primary: ui::t!("welcome.init.open"),
            enabled: false,
            hint: Some(ui::t!("welcome.init.hint.choose_another")),
        },
        Err(_) => StatusSpec {
            kind: StatusKind::Failed,
            banner: Some((BannerKind::Error, ui::t!("welcome.init.banner.read_failed"))),
            primary: ui::t!("welcome.init.open"),
            enabled: false,
            hint: Some(ui::t!("welcome.init.hint.choose_another")),
        },
    }
}

/// A plain folder with `count` repositories inside: open them as a project.
fn contains_spec(count: usize) -> StatusSpec {
    StatusSpec {
        kind: StatusKind::ContainsRepos,
        banner: Some((
            BannerKind::Info,
            ui::i18n::t_count("projects.open.title", count as u64, &[]),
        )),
        primary: ui::t!("projects.open.primary_more"),
        enabled: true,
        hint: None,
    }
}

fn plain_spec(dialog: DialogKind, branch_blank: bool) -> StatusSpec {
    StatusSpec {
        kind: StatusKind::Plain,
        banner: Some((BannerKind::Info, ui::t!("welcome.init.banner.not_repo"))),
        primary: plain_primary(dialog),
        enabled: !branch_blank,
        hint: branch_blank.then(|| ui::t!("welcome.init.hint.branch_blank")),
    }
}

fn primary_label(dialog: DialogKind) -> SharedString {
    match dialog {
        DialogKind::Open => ui::t!("welcome.init.open"),
        DialogKind::Initialize => ui::t!("welcome.init.initialize"),
    }
}

fn plain_primary(dialog: DialogKind) -> SharedString {
    match dialog {
        DialogKind::Open => ui::t!("welcome.init.initialize_and_open"),
        DialogKind::Initialize => ui::t!("welcome.init.initialize"),
    }
}

/// The plain part of the banner body: the sentences without mono spans.
pub(crate) fn banner_body(flow: &InitFlow, dialog: DialogKind) -> Option<SharedString> {
    match flow.result()? {
        Ok(FolderProbe::Plain) if flow.contains.is_some() && dialog == DialogKind::Open => {
            let scan = flow.contains.as_ref()?;
            let folder = display_path(&scan.root, crate::format::home_dir().as_deref());
            Some(ui::t!("projects.open.banner_body", folder = folder))
        }
        Ok(FolderProbe::Plain) => Some(ui::t!("welcome.init.body.plain")),
        Ok(FolderProbe::Missing) if dialog == DialogKind::Open => {
            Some(ui::t!("welcome.init.body.missing_open"))
        }
        Ok(FolderProbe::Missing) => Some(ui::t!("welcome.init.body.missing_init")),
        Err(error) => Some(error.message.clone()),
        _ => None,
    }
}

/// The banner's rich body (mono spans) for a repository or a nested folder.
/// `Banner` takes plain text, so this element sits after it instead of
/// re-implementing the banner.
pub(crate) fn details(
    flow: &InitFlow,
    home: Option<&Path>,
    colors: ThemeColors,
) -> Option<AnyElement> {
    match flow.result()? {
        Ok(FolderProbe::Repo {
            root,
            branch,
            commits,
        }) => {
            let branch = branch.clone().map_or_else(
                || ui::t!("welcome.init.details.detached_head"),
                SharedString::from,
            );
            let commits = usize::try_from(*commits).unwrap_or(usize::MAX);
            Some(
                ui::i18n::sentence(
                    ui::i18n::t_count_pieces(
                        "welcome.init.details.repo",
                        u64::try_from(commits).unwrap_or(u64::MAX),
                        &[("n", &format_count(commits))],
                        &["repo", "branch"],
                    ),
                    vec![
                        div()
                            .font_family(FONT_MONO)
                            .child(repo_name(root.as_path()))
                            .into_any_element(),
                        div()
                            .font_family(FONT_MONO)
                            .child(branch)
                            .into_any_element(),
                    ],
                )
                .text_size(FS_BASE)
                .text_color(colors.muted)
                .into_any_element(),
            )
        }
        Ok(FolderProbe::Nested { root }) => {
            let root = display_path(root.as_path(), home);
            Some(
                ui::i18n::sentence(
                    ui::i18n::t_pieces("welcome.init.details.root", &[], &["root"]),
                    vec![div()
                        .font_family(FONT_MONO)
                        .max_w(px(420.))
                        .truncate()
                        .child(root)
                        .into_any_element()],
                )
                .text_size(FS_BASE)
                .text_color(colors.muted)
                .into_any_element(),
            )
        }
        _ => None,
    }
}

/// Called with the root to open and whether `git init` just created it.
pub(crate) type OpenCallback = Rc<dyn Fn(std::path::PathBuf, bool, &mut Window, &mut App)>;

/// The probe and init state of one dialog.
pub(crate) struct InitFlow {
    git: Result<Arc<Git>, Arc<Error>>,
    /// Set once the user typed in the field or picked a folder there; an empty
    /// field has no status.
    generation: u64,
    probing: bool,
    result: Option<ProbeResult>,
    /// Whether a plain folder is also scanned for repositories (the Open dialog).
    scan_repos: bool,
    /// Stops the folder scan of the probe before the latest one.
    scan_cancel: Option<Arc<AtomicBool>>,
    /// The repositories inside the probed folder when it is plain; set with `result`.
    contains: Option<RepoScan>,
    initial_commit: bool,
    busy: bool,
    /// Set once an open is scheduled; a second activation before it runs must
    /// not open the same folder twice.
    opening: bool,
    error: Option<SharedString>,
    on_open: Option<OpenCallback>,
}

impl Drop for InitFlow {
    /// A closed dialog stops the scan still walking for it.
    fn drop(&mut self) {
        self.cancel_scan();
    }
}

impl InitFlow {
    pub fn new(git: Result<Arc<Git>, Arc<Error>>) -> Self {
        Self {
            git,
            generation: 0,
            probing: false,
            result: None,
            scan_repos: false,
            scan_cancel: None,
            contains: None,
            // Both dialogs start with the initial commit on.
            initial_commit: true,
            busy: false,
            opening: false,
            error: None,
            on_open: None,
        }
    }

    /// The repository the dialog opens: the caller closes itself there.
    pub fn set_on_open(&mut self, on_open: OpenCallback) {
        self.on_open = Some(on_open);
    }

    /// A plain folder is scanned for repositories too: the Open dialog offers
    /// them as a project.
    pub fn scan_for_repositories(&mut self) {
        self.scan_repos = true;
    }

    /// The repositories found inside the probed plain folder.
    pub fn contains(&self) -> Option<&RepoScan> {
        self.contains.as_ref()
    }

    /// Whether the last probe found a plain folder that `git init` may turn
    /// into a repository (not one that holds repositories already).
    pub fn offers_init(&self) -> bool {
        matches!(self.result, Some(Ok(FolderProbe::Plain))) && self.contains.is_none()
    }

    pub fn result(&self) -> Option<&ProbeResult> {
        self.result.as_ref()
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn initial_commit(&self) -> bool {
        self.initial_commit
    }

    pub fn spec(&self, dialog: DialogKind, field_empty: bool, branch_blank: bool) -> StatusSpec {
        status_spec(
            dialog,
            field_empty,
            self.probing,
            self.result.as_ref(),
            self.contains.as_ref().map(|scan| scan.repos.len()),
            branch_blank,
        )
    }

    pub fn set_initial_commit(&mut self, on: bool, cx: &mut Context<Self>) {
        self.initial_commit = on;
        cx.notify();
    }

    /// An empty field has no status: drop any result and any probe in flight.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.cancel_scan();
        self.probing = false;
        self.result = None;
        self.contains = None;
        cx.notify();
    }

    /// Tells the folder scan of the previous probe to stop walking.
    fn cancel_scan(&mut self) {
        if let Some(flag) = self.scan_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Starts a probe for `path`, after the debounce or at once.
    pub fn probe(&mut self, path: std::path::PathBuf, debounced: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        // The scan of an older probe walks no further: its answer is dropped.
        self.cancel_scan();
        let cancel = Arc::new(AtomicBool::new(false));
        self.scan_cancel = Some(cancel.clone());
        self.probing = true;
        // A new folder is a new attempt: an error about the previous one is
        // stale now.
        self.error = None;
        cx.notify();
        let git = self.git.clone();
        let scan = self.scan_repos;
        cx.spawn(async move |this, cx| {
            if debounced {
                cx.background_executor().timer(PROBE_DEBOUNCE).await;
            }
            // A keystroke after this probe was scheduled made it obsolete.
            let current = this.update(cx, |flow, _| flow.generation).ok();
            if current != Some(generation) {
                return;
            }
            let (result, contains) =
                cx.background_executor()
                    .spawn(async move {
                        let result = match git {
                            Ok(git) => probe_folder(git, &path)
                                .map_err(|error| ProbeError::from_error(&error)),
                            Err(error) => Err(ProbeError::from_error(&error)),
                        };
                        // The same task, so the scan is debounced and cancelled
                        // with the probe.
                        let contains = match &result {
                            Ok(FolderProbe::Plain) if scan => scan_repos(&path, Some(cancel)),
                            _ => None,
                        };
                        (result, contains)
                    })
                    .await;
            this.update(cx, |flow, cx| {
                flow.finish_probe(generation, result, contains, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_probe(
        &mut self,
        generation: u64,
        result: ProbeResult,
        contains: Option<RepoScan>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.probing = false;
        self.result = Some(result);
        self.contains = contains;
        cx.notify();
    }

    /// `git init` the folder; the callback opens the new repository. On a
    /// failure the folder is probed again: the repository may exist even
    /// though the initial commit did not happen, and then the dialog offers
    /// "Open" instead of a dead end.
    pub fn start_init(
        &mut self,
        path: std::path::PathBuf,
        branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                let message = error.to_string();
                self.probe(path, false, cx);
                self.fail(message, cx);
                return;
            }
        };
        self.busy = true;
        self.error = None;
        cx.notify();

        let initial_commit = self.initial_commit;
        let init_path = path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    Repo::init_with(git, &init_path, branch.as_deref(), initial_commit)
                        .map(|repo| repo.root().to_path_buf())
                        .map_err(|error| error.to_string())
                })
                .await;
            this.update_in(cx, |flow, window, cx| {
                flow.finish_init(result, path, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_init(
        &mut self,
        result: Result<std::path::PathBuf, String>,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        // The fields were disabled while `git init` ran, so `path` is still
        // what the folder field shows; the re-probe below cannot resurrect an
        // older folder.
        cx.notify();
        match result {
            Ok(root) => {
                if let Some(on_open) = self.on_open.clone() {
                    on_open(root, true, window, cx);
                }
            }
            Err(message) => {
                // The repository may have been created before the commit
                // failed: re-probe so the primary becomes "Open".
                self.probe(path, false, cx);
                self.fail(message, cx);
            }
        }
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        let message = message.trim();
        self.busy = false;
        self.error = Some(if message.is_empty() {
            ui::t!("welcome.init.error.no_message")
        } else {
            SharedString::from(message.to_owned())
        });
        cx.notify();
    }

    /// Opens a folder that already is a repository root.
    ///
    /// Both dialogs call this from inside their own update, which still holds
    /// the dialog's entity lease; the callback re-enters the dialog to close
    /// it, so it has to run after that update returned — otherwise gpui
    /// panics with a double lease.
    pub fn open_root(
        &mut self,
        root: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.opening {
            return;
        }
        self.opening = true;
        cx.defer_in(window, move |flow, window, cx| {
            if let Some(on_open) = flow.on_open.clone() {
                on_open(root, false, window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The banner with its title as plain text, for comparing against English.
    fn banner(spec: &StatusSpec) -> Option<(BannerKind, &str)> {
        spec.banner
            .as_ref()
            .map(|(kind, title)| (*kind, title.as_ref()))
    }

    fn repo() -> ProbeResult {
        Ok(FolderProbe::Repo {
            root: PathBuf::from("/home/user/gitwarp"),
            branch: Some("main".to_owned()),
            commits: 21,
        })
    }

    #[test]
    fn dropping_the_flow_cancels_the_running_scan() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut flow = InitFlow::new(Ok(crate::test_support::git()));
        flow.scan_cancel = Some(flag.clone());
        drop(flow);
        assert!(flag.load(Ordering::Relaxed));
    }

    #[test]
    fn an_empty_field_asks_for_a_folder_and_disables_open() {
        let spec = status_spec(DialogKind::Open, true, false, None, None, false);
        assert_eq!(spec.kind, StatusKind::Empty);
        assert_eq!(spec.banner, None);
        assert_eq!(spec.primary, "Open");
        assert!(!spec.enabled);
        assert_eq!(spec.hint.as_deref(), Some("Choose a folder to continue"));
    }

    #[test]
    fn a_repository_root_keeps_the_previous_banner_while_probing() {
        let repo = repo();
        let ready = status_spec(DialogKind::Open, false, false, Some(&repo), None, false);
        assert_eq!(
            (ready.kind, banner(&ready)),
            (
                StatusKind::Repo,
                Some((BannerKind::Ok, "Git repository found"))
            )
        );
        assert_eq!(
            (ready.primary.as_ref(), ready.enabled, ready.hint.as_deref()),
            ("Open", true, None)
        );

        // Typing again: the same banner stays, the button goes dead and the
        // footer says what is happening.
        let probing = status_spec(DialogKind::Open, false, true, Some(&repo), None, false);
        assert_eq!(probing.kind, StatusKind::Probing);
        assert_eq!(probing.banner, ready.banner);
        assert_eq!(probing.primary, "Open");
        assert!(!probing.enabled);
        assert_eq!(probing.hint.as_deref(), Some("Checking the folder…"));
    }

    #[test]
    fn a_nested_folder_opens_the_root() {
        let nested = Ok(FolderProbe::Nested {
            root: PathBuf::from("/home/user/gitwarp"),
        });
        let spec = status_spec(DialogKind::Open, false, false, Some(&nested), None, false);
        assert_eq!(spec.kind, StatusKind::Nested);
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Warn, "This folder is inside a repository"))
        );
        assert_eq!(
            (spec.primary.as_ref(), spec.enabled, spec.hint.as_deref()),
            ("Open", true, None)
        );
    }

    #[test]
    fn a_plain_folder_initializes_and_needs_a_branch() {
        let plain = Ok(FolderProbe::Plain);
        let ready = status_spec(DialogKind::Open, false, false, Some(&plain), None, false);
        assert_eq!(ready.kind, StatusKind::Plain);
        assert_eq!(
            banner(&ready),
            Some((BannerKind::Info, "Not a Git repository yet"))
        );
        assert_eq!(
            (ready.primary.as_ref(), ready.enabled, ready.hint.as_deref()),
            ("Initialize and open", true, None)
        );

        let blank = status_spec(DialogKind::Open, false, false, Some(&plain), None, true);
        assert_eq!(blank.primary, "Initialize and open");
        assert!(!blank.enabled);
        assert_eq!(blank.hint.as_deref(), Some("Enter a default branch name"));
    }

    #[test]
    fn a_missing_folder_reports_the_error_and_hints_at_browse() {
        let missing = Ok(FolderProbe::Missing);
        let spec = status_spec(DialogKind::Open, false, false, Some(&missing), None, false);
        assert_eq!(spec.kind, StatusKind::Missing);
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Error, "Folder does not exist"))
        );
        assert_eq!((spec.primary.as_ref(), spec.enabled), ("Open", false));
        assert_eq!(spec.hint.as_deref(), Some("Choose an existing folder"));
    }

    #[test]
    fn a_failed_probe_shows_gits_message_and_a_way_out() {
        let failed: ProbeResult = Err(ProbeError {
            message: "git rev-parse failed (exit 128)".into(),
            git_unavailable: false,
        });
        let spec = status_spec(DialogKind::Open, false, false, Some(&failed), None, false);
        assert_eq!(spec.kind, StatusKind::Failed);
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Error, "Could not read this folder"))
        );
        assert_eq!((spec.primary.as_ref(), spec.enabled), ("Open", false));
        assert_eq!(spec.hint.as_deref(), Some("Choose another folder"));
    }

    #[test]
    fn a_missing_git_does_not_blame_the_folder() {
        let failed: ProbeResult = Err(ProbeError {
            message: "git was not found".into(),
            git_unavailable: true,
        });
        let spec = status_spec(DialogKind::Open, false, false, Some(&failed), None, false);
        assert_eq!(spec.kind, StatusKind::GitUnavailable);
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Error, "Git is unavailable"))
        );
        assert!(!spec.enabled);
    }

    #[test]
    fn the_initialize_dialog_offers_to_open_an_existing_repository() {
        let repo = repo();
        let spec = status_spec(
            DialogKind::Initialize,
            false,
            false,
            Some(&repo),
            None,
            false,
        );
        assert_eq!(spec.kind, StatusKind::Repo);
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Warn, "This folder is already a repository"))
        );
        assert_eq!(
            (spec.primary.as_ref(), spec.enabled),
            ("Open", true),
            "an existing repository must be opened, not initialized"
        );

        let nested = Ok(FolderProbe::Nested {
            root: PathBuf::from("/home/user/gitwarp"),
        });
        let spec = status_spec(
            DialogKind::Initialize,
            false,
            false,
            Some(&nested),
            None,
            false,
        );
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Warn, "This folder is already a repository"))
        );
        assert_eq!(spec.primary, "Open");
    }

    #[test]
    fn the_initialize_dialog_accepts_a_missing_folder() {
        let missing = Ok(FolderProbe::Missing);
        let spec = status_spec(
            DialogKind::Initialize,
            false,
            false,
            Some(&missing),
            None,
            false,
        );
        assert_eq!(spec.kind, StatusKind::Plain);
        assert_eq!(spec.primary, "Initialize");
        assert!(spec.enabled);
        assert_eq!(spec.hint, None);
    }

    fn found(count: usize) -> RepoScan {
        RepoScan {
            root: PathBuf::from("/home/user/web-platform"),
            repos: (0..count)
                .map(|n| git_core::FoundRepo {
                    path: PathBuf::from(format!("/home/user/web-platform/r{n}")),
                    branch: Some("main".to_owned()),
                })
                .collect(),
            truncated: false,
        }
    }

    #[test]
    fn a_plain_folder_with_repositories_offers_a_project_in_the_open_dialog() {
        let plain = Ok(FolderProbe::Plain);
        let spec = status_spec(DialogKind::Open, false, false, Some(&plain), Some(3), false);
        assert_eq!(spec.kind, StatusKind::ContainsRepos);
        assert_eq!(
            banner(&spec),
            Some((BannerKind::Info, "This folder contains 3 git repositories"))
        );
        assert_eq!(
            (spec.primary.as_ref(), spec.enabled, spec.hint.as_deref()),
            ("Open as project…", true, None),
            "the initialize offer is replaced, and a blank branch does not matter"
        );
        let blank = status_spec(DialogKind::Open, false, false, Some(&plain), Some(1), true);
        assert!(blank.enabled);
        assert_eq!(
            banner(&blank),
            Some((BannerKind::Info, "This folder contains 1 git repository"))
        );

        // While the next probe runs the banner stays and the button goes dead.
        let probing = status_spec(DialogKind::Open, false, true, Some(&plain), Some(3), false);
        assert_eq!(probing.kind, StatusKind::Probing);
        assert_eq!(probing.banner, spec.banner);
        assert!(!probing.enabled);
    }

    #[test]
    fn the_initialize_dialog_never_offers_a_project() {
        let plain = Ok(FolderProbe::Plain);
        let spec = status_spec(
            DialogKind::Initialize,
            false,
            false,
            Some(&plain),
            Some(3),
            false,
        );
        assert_eq!(spec.kind, StatusKind::Plain);
        assert_eq!(spec.primary, "Initialize");
    }

    #[test]
    fn the_banner_body_names_the_folder() {
        let mut flow = InitFlow::new(Err(Arc::new(Error::PathNotFound {
            path: PathBuf::from("/x"),
        })));
        flow.result = Some(Ok(FolderProbe::Plain));
        assert_eq!(
            banner_body(&flow, DialogKind::Open).as_deref(),
            Some("You can initialize one here and open it.")
        );
        flow.contains = Some(found(2));
        assert!(!flow.offers_init());
        let body = banner_body(&flow, DialogKind::Open).unwrap();
        assert!(
            body.ends_with(
                "web-platform is not a repository itself, but git repositories were found inside it."
            ),
            "{body}"
        );
        assert_eq!(
            banner_body(&flow, DialogKind::Initialize).as_deref(),
            Some("You can initialize one here and open it.")
        );
    }
}
