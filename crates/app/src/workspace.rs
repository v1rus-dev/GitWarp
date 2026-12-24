//! The window shell: client-side decorations, the frame and the switch between
//! the welcome and repository content.
//!
//! A single window is opened at start; opening a repository or showing the
//! welcome screen swaps the content of this root view instead of opening
//! another window (on Linux the app quits with its last window).
//!
//! Each content view renders its own full column — titlebar, body, status bar —
//! through the helpers in this module, so the frame only owns the decorations.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    actions, canvas, div, point, px, size, App, AppContext, Bounds, Context, CursorStyle,
    Decorations, Div, Entity, HitboxBehavior, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, ParentElement, Pixels, Point, Render, RenderOnce, ResizeEdge, SharedString,
    Styled, Subscription, Task, Tiling, TitlebarOptions, Window, WindowBackgroundAppearance,
    WindowBounds, WindowControlArea, WindowDecorations, WindowOptions,
};

use git_core::{Error, Git, GitChoice};
use ui::metrics::{BAR, FONT_UI, FS_BASE, R_WINDOW};
use ui::theme::ActiveTheme;
use ui::{overlay, WindowControls};

use crate::clone_dialog::CloneDialog;
use crate::credential_dialog::CredentialDialog;
use crate::host_key_dialog::HostKeyDialog;
use crate::network_service::{CredentialPrompt, HostKeyRequest, NetworkService, Prompt};
use crate::open_dialog::OpenRepoDialog;
use crate::palette::OpenPalette;
use crate::project_bulk::BulkKind;
use crate::project_panel::ProjectAction;
use crate::project_session::ProjectSession;
use crate::repo_view::{
    FocusSearch, OpenBranchSwitcher, OpenRepoSwitcher, OpenWorktreeSwitcher, PullBranch,
    PushBranch, RepositoryView, ToggleDetails, ToggleSidebar,
};
use crate::settings_ui::{Page, SettingsView};
use crate::welcome::WelcomeView;

actions!(
    workspace,
    [
        OpenRepositoryDialog,
        OpenCloneDialog,
        NewProject,
        OpenProjectFolder,
        SwitchProject,
        OpenProjectOverview,
        FetchAllRepos,
        PullAllRepos,
        PushAllRepos,
        AddRepositoryToProject,
        RescanProjectFolder,
        RenameProject,
        CloseProject,
        RemoveProject,
        OpenSettings,
        ShowAbout,
        ShowKeyboardShortcuts,
        OpenReleaseNotes,
        OpenIssueTracker,
        CheckForUpdates,
        OpenGitSettings,
        CloseWindow,
        MinimizeWindow,
        ZoomWindow,
        CloseRepository,
        NextProjectRepo,
        PrevProjectRepo
    ]
);

/// The shadow and resize border drawn around the client-side frame.
const INSET: Pixels = px(10.);

/// How often an open prompt dialog is checked for having been dismissed.
const PROMPT_POLL: Duration = Duration::from_millis(120);

/// What the frame shows below the decorations.
enum Content {
    /// Before [`Workspace::new`] has built the first content view: never
    /// rendered, but the welcome screen must not be built for a repository
    /// start.
    Empty,
    Welcome(Entity<WelcomeView>),
    Repository(Entity<RepositoryView>),
    /// A project: its session shows one repository, the others stay parked.
    Project(Entity<ProjectSession>),
}

/// The window root: frame, decorations and the current content view.
pub struct Workspace {
    content: Content,
    /// The resolved git, or why there is none; shared by the views.
    git: Result<Arc<Git>, Arc<Error>>,
    /// What the user asked for; [`Workspace::retry_git`] resolves it again.
    git_choice: GitChoice,
    /// The resize edge under the pointer in the frame's inset band, if any.
    /// The band only repaints when this changes, so the cursor follows it.
    last_resize_edge: Option<ResizeEdge>,
    /// The settings window, drawn over the current content. `None` once closed.
    settings: Option<Entity<SettingsView>>,
    /// The Open-from-folder dialog, kept so its state survives the frames.
    dialog: Option<Entity<OpenRepoDialog>>,
    /// The Clone dialog opened from a repository window; on the welcome
    /// screen the welcome view owns it.
    clone_dialog: Option<Entity<CloneDialog>>,
    /// The New project dialog opened from a project window's dropdown; on the
    /// welcome screen the welcome view owns it.
    project_dialog: Option<Entity<crate::new_project_dialog::NewProjectDialog>>,
    /// The Switch Project picker, while one is open.
    project_picker: Option<Entity<crate::project_picker::ProjectPicker>>,
    /// The "This folder contains N git repositories" dialog.
    open_folder_dialog: Option<Entity<crate::open_folder_project_dialog::OpenFolderProjectDialog>>,
    /// The Open-from-folder dialog was opened in a project window: what it
    /// opens replaces the project instead of going to a new window.
    leave_project_on_open: bool,
    /// A git credential question, while one is open, and where its answer
    /// goes (see [`Self::release_prompts`]).
    credential: Option<(Entity<CredentialDialog>, Sender<Option<String>>)>,
    /// An SSH host-key question, while one is open, and where its answer goes.
    host_key: Option<(Entity<HostKeyDialog>, Sender<bool>)>,
    /// The questions that wait until the open dialog of their kind is gone.
    credential_queue: VecDeque<CredentialPrompt>,
    host_key_queue: VecDeque<HostKeyRequest>,
    /// Watches the open prompt dialogs; `None` while there is none.
    prompt_poll: Option<Task<()>>,
    /// Repaints when the decorations change (windows forced to server-side
    /// decorations, tiling on maximise/snap).
    _decorations: Subscription,
}

impl Workspace {
    /// Opens `path` as the repository, or the welcome screen when it is `None`.
    pub fn new(
        path: Option<PathBuf>,
        git: Result<Arc<Git>, Arc<Error>>,
        git_choice: GitChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::empty(git, git_choice, window, cx);
        match path {
            Some(path) => this.open_repository(path, window, cx),
            None => this.show_welcome(window, cx),
        }
        this
    }

    /// Opens the project `id` (the welcome screen when there is no such
    /// project any more).
    pub fn new_project(
        id: &str,
        git: Result<Arc<Git>, Arc<Error>>,
        git_choice: GitChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::empty(git, git_choice, window, cx);
        this.open_project(id, window, cx);
        if matches!(this.content, Content::Empty) {
            this.show_welcome(window, cx);
        }
        this
    }

    fn empty(
        git: Result<Arc<Git>, Arc<Error>>,
        git_choice: GitChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let decorations = cx.observe_window_appearance(window, |_, _, cx| cx.notify());
        cx.on_release(Self::release_prompts).detach();
        Self {
            // Only a welcome start builds the welcome screen (item: it is
            // expensive and a repository start never shows it).
            content: Content::Empty,
            git,
            git_choice,
            last_resize_edge: None,
            settings: None,
            dialog: None,
            clone_dialog: None,
            project_dialog: None,
            project_picker: None,
            open_folder_dialog: None,
            leave_project_on_open: false,
            credential: None,
            host_key: None,
            credential_queue: VecDeque::new(),
            host_key_queue: VecDeque::new(),
            prompt_poll: None,
            _decorations: decorations,
        }
    }

    /// Asks the user `prompt` in this window: at once, or after the questions
    /// of the same kind that came before it.
    pub(crate) fn show_prompt(
        &mut self,
        prompt: Prompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match prompt {
            Prompt::Credential(prompt) => self.credential_queue.push_back(prompt),
            Prompt::HostKey(request) => self.host_key_queue.push_back(request),
        }
        self.advance_prompts(window, cx);
        if self.prompt_poll.is_none() {
            self.prompt_poll = Some(self.poll_prompts(window, cx));
        }
    }

    /// A dialog dismissed with Esc or the scrim tells nobody, so its layer is
    /// checked on a timer, for as long as a prompt dialog is open.
    fn poll_prompts(&self, window: &Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(PROMPT_POLL).await;
            let open = this.update_in(cx, |this, window, cx| {
                this.advance_prompts(window, cx);
                let open = this.credential.is_some() || this.host_key.is_some();
                if !open {
                    // Cleared in the same update as the check, so the next
                    // prompt starts a new poll.
                    this.prompt_poll = None;
                }
                open
            });
            if !open.unwrap_or(false) {
                break;
            }
        })
    }

    /// The window is closed: cancels the open questions and hands those nobody
    /// saw back to the service; the router finds them another window.
    fn release_prompts(&mut self, cx: &mut App) {
        // Not left to the drop of the dialogs: the elements a dialog is first
        // built with live in a GPUI arena that is never cleared, and their
        // click handlers keep the dialog and its reply channel alive.
        if let Some((_, reply)) = self.credential.take() {
            let _ = reply.send(None);
        }
        if let Some((_, reply)) = self.host_key.take() {
            let _ = reply.send(false);
        }
        let Some(service) = cx.try_global::<NetworkService>() else {
            return;
        };
        let credentials = self.credential_queue.drain(..).map(Prompt::Credential);
        let host_keys = self.host_key_queue.drain(..).map(Prompt::HostKey);
        for prompt in credentials.chain(host_keys) {
            service.send_prompt(prompt);
        }
    }

    /// Drops the state of a dialog whose layer is closed and opens the next
    /// question: one credential and one host-key modal at a time.
    fn advance_prompts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((dialog, _)) = &self.credential {
            let gone = dialog.update(cx, |dialog, cx| dialog.layer_gone(window, cx));
            if gone {
                self.credential = None;
            }
        }
        if let Some((dialog, _)) = &self.host_key {
            let gone = dialog.update(cx, |dialog, cx| dialog.layer_gone(window, cx));
            if gone {
                self.host_key = None;
            }
        }

        if self.credential.is_none() {
            if let Some(prompt) = self.credential_queue.pop_front() {
                let reply = prompt.reply.clone();
                let dialog = crate::credential_dialog::open(prompt, window, cx);
                self.credential = Some((dialog, reply));
            }
        }
        if self.host_key.is_none() {
            if let Some(request) = self.host_key_queue.pop_front() {
                let reply = request.reply.clone();
                let dialog = crate::host_key_dialog::open(request, window, cx);
                self.host_key = Some((dialog, reply));
            }
        }
    }

    /// The text of the open credential question.
    #[cfg(test)]
    pub(crate) fn credential_for_test(&self, cx: &App) -> Option<SharedString> {
        let (dialog, _) = self.credential.as_ref()?;
        Some(dialog.read(cx).prompt_for_test())
    }

    /// The host of the open host-key question.
    #[cfg(test)]
    pub(crate) fn host_key_for_test(&self, cx: &App) -> Option<SharedString> {
        let (dialog, _) = self.host_key.as_ref()?;
        Some(dialog.read(cx).address_for_test())
    }

    #[cfg(test)]
    pub(crate) fn polls_prompts_for_test(&self) -> bool {
        self.prompt_poll.is_some()
    }

    /// Switches to the repository at `path`. In a project window a repository
    /// of the project is shown by the session, and anything else (a worktree,
    /// a clone, a folder the user picked) opens in a new window so the project
    /// stays as it is; only [`Self::leave_project_and_open`] and the Open
    /// dialog leave it.
    pub fn open_repository(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Content::Project(session) = &self.content {
            if std::mem::take(&mut self.leave_project_on_open) {
                self.leave_project_and_open(path, window, cx);
            } else if session.read(cx).has_repo(&path) {
                ProjectSession::request_switch(&session.downgrade(), path, window, cx);
            } else {
                self.open_repository_window(path, window, cx);
            }
            return;
        }
        self.open_repository_at_day(path, None, window, cx);
    }

    /// Replaces the project with the single repository at `path`: it counts as
    /// opened (Recent) and the project is no longer the one to reopen at launch.
    pub fn leave_project_and_open(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_repository_at_day(path, None, window, cx);
    }

    /// Clears the project that `OnLaunch::Last` would reopen.
    fn forget_last_project(cx: &mut App) {
        let remembered = cx
            .try_global::<crate::AppSettings>()
            .is_some_and(|state| state.settings.last_project.is_some());
        if remembered {
            crate::update_settings(cx, |settings| settings.last_project = None);
        }
    }

    /// Opens the New project dialog from a project window.
    pub fn open_new_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = &self.project_dialog {
            if !dialog.read(cx).layer_gone(window, cx) {
                return;
            }
        }
        self.project_dialog = Some(crate::new_project_dialog::open(
            cx.weak_entity(),
            window,
            cx,
        ));
    }

    /// The Project menu's "New Project…": the welcome screen owns its dialog
    /// state, every other window uses the workspace's.
    pub fn new_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Content::Welcome(view) = &self.content {
            view.update(cx, |view, cx| view.open_new_project_dialog(window, cx));
            return;
        }
        self.open_new_project_dialog(window, cx);
    }

    /// "Open Project Folder…": asks for a folder and routes it (see
    /// [`crate::open_folder_project_dialog::route_folder`]). An explicit way
    /// out of a project: a repository replaces it.
    pub fn open_project_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = crate::open_dialog::pick_folder(cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = picked.await;
            this.update_in(cx, |workspace, window, cx| match outcome {
                crate::open_dialog::Browse::Picked(Some(path)) => {
                    workspace.route_project_folder(path, window, cx)
                }
                crate::open_dialog::Browse::Picked(None)
                | crate::open_dialog::Browse::Cancelled => {}
                crate::open_dialog::Browse::Failed(message) => {
                    crate::new_project_dialog::picker_failed(message, window, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    /// Classifies `path` off the UI thread and acts on the answer.
    pub(crate) fn route_project_folder(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let projects = crate::welcome_projects::with_projects(cx, |projects| projects.to_vec());
        cx.spawn_in(window, async move |this, cx| {
            let route = cx
                .background_executor()
                .spawn(async move {
                    crate::open_folder_project_dialog::classify_folder(git, &projects, &path)
                })
                .await;
            this.update_in(cx, |workspace, window, cx| {
                workspace.apply_folder_route(route, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn apply_folder_route(
        &mut self,
        route: Result<crate::open_folder_project_dialog::FolderRoute, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::open_folder_project_dialog::FolderRoute;
        match route {
            Ok(FolderRoute::Project(id)) => self.open_project(&id, window, cx),
            Ok(FolderRoute::Repository(root)) => self.leave_project_and_open(root, window, cx),
            Ok(FolderRoute::Contains(scan)) => self.show_open_folder_project(scan, window, cx),
            Ok(FolderRoute::Nothing) => {
                ui::toast::show(
                    ui::ToastKind::Info,
                    ui::t!("projects.new.none_title"),
                    window,
                    cx,
                );
            }
            Err(message) => {
                ui::toast::show(ui::ToastKind::Error, message, window, cx);
            }
        }
    }

    /// Shows the "This folder contains N git repositories" dialog for `scan`;
    /// an open one is left alone.
    pub(crate) fn show_open_folder_project(
        &mut self,
        scan: crate::open_folder_project_dialog::RepoScan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = &self.open_folder_dialog {
            if !dialog.read(cx).layer_gone(window, cx) {
                return;
            }
        }
        self.open_folder_dialog = Some(crate::open_folder_project_dialog::open(
            cx.weak_entity(),
            scan,
            window,
            cx,
        ));
    }

    /// The shown repository's view: the repository itself, or the project
    /// session's active one. `None` on the welcome screen and while a project
    /// shows a missing folder.
    fn active_view(&self, cx: &App) -> Option<Entity<RepositoryView>> {
        match &self.content {
            Content::Repository(view) => Some(view.clone()),
            Content::Project(session) => session.read(cx).active_view(),
            Content::Welcome(_) | Content::Empty => None,
        }
    }

    /// Switches to the repository at `path`, with its History already
    /// filtered to `day` (the welcome screen's activity card).
    pub fn open_repository_at_day(
        &mut self,
        path: PathBuf,
        day: Option<crate::history_view::DayFilter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| RepositoryView::new(path.clone(), git, workspace, true, window, cx));
        let name = repo_name(&path);
        let focus = view.read(cx).focus_handle();
        if day.is_some() {
            // The day query runs on its own `git log`, so the filter does not
            // have to wait for the history to load.
            let history = view.read(cx).history();
            history.update(cx, |history, cx| history.set_day_filter(day, cx));
        }
        // What the next launch reopens is this repository now, when it
        // replaces the project of this window (a repository opened in another
        // window leaves the remembered project alone).
        if matches!(self.content, Content::Project(_)) {
            Self::forget_last_project(cx);
        }
        self.content = Content::Repository(view);
        window.set_window_title(&format!("{name} — GitWarp"));
        // The keyboard belongs to the new content at once, like the welcome
        // list gets it in `show_welcome`.
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Opens the project `id` in this window, at the repository it was used
    /// at last (else its first one), and remembers it as the one to reopen at
    /// launch. The session records the repository once it is shown.
    pub fn open_project(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let record = crate::welcome_projects::with_projects(cx, |projects| {
            projects.iter().find(|project| project.id == id).cloned()
        });
        let Some(record) = record else {
            return;
        };
        let title = format!("{} — GitWarp", record.name);
        let remembered = record.id.clone();
        crate::update_settings(cx, |settings| settings.last_project = Some(remembered));
        let git = self.git.clone();
        let workspace = cx.weak_entity();
        let session = cx.new(|cx| ProjectSession::new(record, git, workspace, window, cx));
        self.content = Content::Project(session);
        window.set_window_title(&title);
        cx.notify();
    }

    /// Opens `path` in a second window, leaving this one on its repository.
    /// Used by the worktree page's "Open" and the add dialog's "Open in a new
    /// window" option.
    pub fn open_repository_window(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let git = self.git.clone();
        let git_choice = self.git_choice.clone();
        let name = repo_name(&path);
        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                window_min_size: Some(size(px(620.), px(420.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(format!("{name} — GitWarp").into()),
                    appears_transparent: true,
                    traffic_light_position: traffic_light_position(),
                }),
                app_id: Some("dev.v1rus.gitwarp".into()),
                icon: crate::app_icon::window_icon(),
                ..Default::default()
            },
            move |window, cx| {
                ui::theme::follow_system(window, cx);
                cx.new(|cx| Workspace::new(Some(path), git, git_choice, window, cx))
            },
        );
        if let Err(error) = opened {
            log::warn!("could not open a worktree window: {error}");
            window.refresh();
        }
    }

    /// Ctrl+Tab and friends: the next or previous repository of the open
    /// project. Outside a project window nothing happens.
    fn cycle_project_repo(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Content::Project(session) = &self.content {
            session.update(cx, |session, cx| session.cycle(forward, window, cx));
        }
    }

    /// Switches back to the welcome screen.
    pub fn show_welcome(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.content, Content::Project(_)) {
            Self::forget_last_project(cx);
        }
        if !matches!(self.content, Content::Welcome(_)) {
            let workspace = cx.weak_entity();
            let view = cx.new(|cx| WelcomeView::new(self.git.clone(), workspace, window, cx));
            self.content = Content::Welcome(view);
        }
        if let Content::Welcome(view) = &self.content {
            // The list takes the keyboard first, so ↑/↓ work without a click.
            let focus = view.read(cx).list_focus();
            window.focus(&focus, cx);
        }
        window.set_window_title("GitWarp");
        cx.notify();
    }

    /// Opens Settings as a window over the current content. The repository or
    /// welcome screen stays underneath and keeps its title.
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.clone() {
            // Already open: keep the current page, just focus it.
            let focus = settings.read(cx).focus_handle();
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        self.open_settings_at(Page::General, window, cx);
    }

    /// Opens Settings on `page`; when Settings is already open, switches its
    /// page instead of stacking a second window.
    pub fn open_settings_at(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(settings) = self.settings.clone() {
            settings.update(cx, |view, cx| view.set_page(page, window, cx));
            let focus = settings.read(cx).focus_handle();
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        let root = self.with_repository(cx, |view, _| view.path().to_path_buf());
        let git = self.git.clone();
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| SettingsView::new(root, git, workspace, page, window, cx));
        let focus = view.read(cx).focus_handle();
        self.settings = Some(view);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Switches the open repository to its Local changes view.
    pub fn show_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_repository(cx, |view, cx| view.show_changes(window, cx));
    }

    /// Closes the settings window, leaving the content it covered as it was.
    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.take().is_none() {
            return;
        }
        match &self.content {
            Content::Repository(_) | Content::Project(_) => {
                if let Some(view) = self.active_view(cx) {
                    let focus = view.read(cx).focus_handle();
                    window.focus(&focus, cx);
                }
            }
            Content::Welcome(view) => {
                let focus = view.read(cx).list_focus();
                window.focus(&focus, cx);
            }
            Content::Empty => {
                self.show_welcome(window, cx);
            }
        }
        // The Git page may have chosen a different executable; resolve it now
        // so the open repository (or the welcome screen) uses it at once.
        let choice = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.git_choice())
            .unwrap_or_default();
        if choice != self.git_choice {
            self.git_choice = choice;
            self.retry_git(window, cx);
        }
        cx.notify();
    }

    /// Opens the "Open from folder" dialog, or brings it back when the user
    /// closed its layer with Esc or the scrim and asks for it again.
    pub fn open_repository_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // In a project window this is a way out: what the user picks replaces
        // the project (and `prune_dialog` forgets it when they cancel).
        self.leave_project_on_open = matches!(self.content, Content::Project(_));
        if let Some(dialog) = &self.dialog {
            if let Some(layer) = dialog.read(cx).layer_id() {
                if overlay::layer_view(layer, window, cx).is_some() {
                    return;
                }
            }
        }
        let git = self.git.clone();
        let workspace = cx.weak_entity();
        self.dialog = Some(crate::open_dialog::open(window, cx, git, workspace));
        cx.notify();
    }

    /// Opens the Clone dialog (Ctrl Shift O). The welcome screen keeps its own
    /// dialog state so its "Clone repository…" row and the key share one.
    pub fn open_clone_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Content::Welcome(view) = &self.content {
            view.update(cx, |view, cx| view.open_clone_dialog(window, cx));
            return;
        }
        if let Some(dialog) = &self.clone_dialog {
            if !dialog.update(cx, |dialog, cx| dialog.layer_gone(window, cx)) {
                return;
            }
        }
        let git = self.git.clone();
        let workspace = cx.weak_entity();
        self.clone_dialog = Some(crate::clone_dialog::open(git, workspace, window, cx));
        cx.notify();
    }

    /// Drops the dialog state once its layer is gone.
    fn prune_dialog(&mut self, window: &Window, cx: &App) {
        let Some(dialog) = &self.dialog else {
            return;
        };
        let open = dialog
            .read(cx)
            .layer_id()
            .is_some_and(|layer| overlay::layer_view(layer, window, cx).is_some());
        if !open {
            self.dialog = None;
            self.leave_project_on_open = false;
        }
    }

    /// Resolve git again (the user may have installed it since) and, when the
    /// same repository is still open, reopen it so its history starts over
    /// with the new handle. A repository the user opened in the meantime wins
    /// over the retry.
    pub fn retry_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = self.git_choice.clone();
        let path = match &self.content {
            Content::Repository(view) => Some(view.read(cx).path().to_path_buf()),
            Content::Welcome(_) | Content::Project(_) | Content::Empty => None,
        };
        // A project window: the session itself is what stays open.
        let project = match &self.content {
            Content::Project(session) => Some(session.downgrade()),
            _ => None,
        };
        cx.spawn_in(window, async move |this, cx| {
            let resolved = cx
                .background_executor()
                .spawn(async move {
                    Git::resolve(choice)
                        .map(|resolution| {
                            if let Some(reason) = resolution.fallback {
                                log::warn!("bundled git unusable, using system git: {reason}");
                            }
                            Arc::new(resolution.git)
                        })
                        .map_err(Arc::new)
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.git = resolved.clone();
                if let Some(session) = project.as_ref().and_then(|weak| weak.upgrade()) {
                    // Still the same project: its views start over with the new git.
                    let same = matches!(&this.content, Content::Project(open) if *open == session);
                    if same {
                        session.update(cx, |session, cx| session.rebuild(resolved, window, cx));
                    }
                    return;
                }
                enum Target {
                    Repository(PathBuf),
                    Welcome,
                    None,
                }
                let target = match &this.content {
                    Content::Repository(view) => {
                        Target::Repository(view.read(cx).path().to_path_buf())
                    }
                    Content::Welcome(_) => Target::Welcome,
                    Content::Project(_) | Content::Empty => Target::None,
                };
                match target {
                    // Still the repository the user retried for.
                    Target::Repository(current) if path.as_ref() == Some(&current) => {
                        this.open_repository(current, window, cx);
                    }
                    // Another repository was opened while the resolve ran.
                    Target::Repository(_) | Target::None => {}
                    Target::Welcome => {
                        let view = match &this.content {
                            Content::Welcome(view) => view.clone(),
                            _ => return,
                        };
                        view.update(cx, |view, cx| view.set_git(resolved, cx));
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// The open repository's view, for the palette's tests.
    #[cfg(test)]
    pub(crate) fn repository_for_test(&self) -> Option<Entity<RepositoryView>> {
        match &self.content {
            Content::Repository(view) => Some(view.clone()),
            Content::Welcome(_) | Content::Project(_) | Content::Empty => None,
        }
    }

    /// The shown repository's view, also inside a project window.
    #[cfg(test)]
    pub(crate) fn active_repository_for_test(&self, cx: &App) -> Option<Entity<RepositoryView>> {
        self.active_view(cx)
    }

    /// The project session, for its tests.
    #[cfg(test)]
    pub(crate) fn project_for_test(&self) -> Option<Entity<ProjectSession>> {
        match &self.content {
            Content::Project(session) => Some(session.clone()),
            _ => None,
        }
    }

    /// The "This folder contains N git repositories" dialog, for its tests.
    #[cfg(test)]
    pub(crate) fn open_folder_dialog_for_test(
        &self,
    ) -> Option<Entity<crate::open_folder_project_dialog::OpenFolderProjectDialog>> {
        self.open_folder_dialog.clone()
    }

    /// The welcome screen's view, for its tests.
    #[cfg(test)]
    pub(crate) fn welcome_for_test(&self) -> Option<Entity<WelcomeView>> {
        match &self.content {
            Content::Welcome(view) => Some(view.clone()),
            Content::Repository(_) | Content::Project(_) | Content::Empty => None,
        }
    }

    /// The picker's test handle, while one is open.
    #[cfg(test)]
    pub(crate) fn project_picker_for_test(
        &self,
    ) -> Option<Entity<crate::project_picker::ProjectPicker>> {
        self.project_picker.clone()
    }

    /// Whether a single repository is shown (not the welcome screen, not a
    /// project); the menu bar greys out File > Close Repository otherwise.
    pub(crate) fn shows_repository(&self) -> bool {
        matches!(self.content, Content::Repository(_))
    }

    /// Whether a project is shown; the menu bar greys out the project-only
    /// items of the Project menu otherwise.
    pub(crate) fn shows_project(&self) -> bool {
        matches!(self.content, Content::Project(_))
    }

    /// What the Project menu greys its items by (all off outside a project).
    pub(crate) fn project_menu_state(&self, cx: &App) -> crate::project_session::ProjectMenuState {
        match &self.content {
            Content::Project(session) => session.read(cx).menu_state(),
            _ => Default::default(),
        }
    }

    /// The id of the project this window shows.
    fn current_project_id(&self, cx: &App) -> Option<String> {
        match &self.content {
            Content::Project(session) => Some(session.read(cx).project_id().to_owned()),
            _ => None,
        }
    }

    /// Opens the Switch Project picker (Ctrl Alt P); an open one is left alone.
    pub fn open_project_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = &self.project_picker {
            if !picker.read(cx).layer_gone(window, cx) {
                return;
            }
        }
        let current = self.current_project_id(cx);
        let git = self.git.as_ref().ok().cloned();
        self.project_picker = Some(crate::project_picker::open(
            cx.weak_entity(),
            current,
            git,
            window,
            cx,
        ));
    }

    /// Runs a project action of the Project menu on the open project's session.
    fn project_action(
        &self,
        action: crate::project_panel::ProjectAction,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Content::Project(session) = &self.content {
            ProjectSession::request_action(&session.downgrade(), action, window, cx);
        }
    }

    /// Runs Fetch / Pull / Push over every repository of the open project.
    fn project_bulk(&self, kind: crate::project_bulk::BulkKind, window: &mut Window, cx: &mut App) {
        if let Content::Project(session) = &self.content {
            ProjectSession::request_bulk(&session.downgrade(), kind, None, window, cx);
        }
    }

    /// Runs `f` on the open repository, if there is one.
    fn with_repository<R>(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut RepositoryView, &mut Context<RepositoryView>) -> R,
    ) -> Option<R> {
        let view = self.active_view(cx)?;
        Some(view.update(cx, f))
    }

    /// Opens the repository dropdown (Ctrl Alt R): the shown view's, or the
    /// session's own while a project shows a missing folder.
    fn open_repo_switcher(&self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.content {
            Content::Repository(view) => {
                view.update(cx, |view, cx| view.open_repo_menu(window, cx))
            }
            Content::Project(session) => {
                session.update(cx, |session, cx| session.open_switcher(window, cx))
            }
            Content::Welcome(_) | Content::Empty => {}
        }
    }
}

/// The titlebar/toolbar container shared by the content views.
///
/// The caller appends its items, one of them [`titlebar_fill`], and finishes
/// with [`titlebar_end`] so the window buttons stay at the right end.
pub fn titlebar(cx: &App) -> Div {
    let colors = cx.theme().colors;
    div()
        .h(BAR)
        .px(px(BAR_PAD))
        .flex()
        .items_center()
        .gap(px(BAR_GAP))
        .bg(colors.bg)
        .border_b_1()
        .border_color(colors.border)
        .text_size(FS_BASE)
        .font_family(FONT_UI)
}

/// [`titlebar`] for a bar that sits at the window's top-left edge.
///
/// On macOS it starts with a draggable spacer so the content clears the
/// traffic lights. Full screen hides them, so the content then sits flush left.
pub fn window_titlebar(window: &Window, cx: &App) -> Div {
    titlebar(cx).when(cfg!(target_os = "macos") && !window.is_fullscreen(), |d| {
        d.child(titlebar_fill().flex_none().w(px(MAC_TRAFFIC_LIGHTS_SPACER)))
    })
}

/// Where macOS puts the traffic lights so they sit on the titlebar's centre line.
///
/// `y` is the gap above *and* below the buttons (gpui sizes the native titlebar
/// container as button height + 2·y), so with the ~14px buttons it is
/// (BAR - 14) / 2. `x` keeps the lights inside [`MAC_TRAFFIC_LIGHTS_INSET`].
/// `None` elsewhere: only macOS reads the option.
pub fn traffic_light_position() -> Option<Point<Pixels>> {
    cfg!(target_os = "macos").then(|| point(px(14.), px(13.)))
}

/// Horizontal padding and child gap of [`titlebar`].
const BAR_PAD: f32 = 12.;
const BAR_GAP: f32 = 6.;

/// Width the macOS traffic lights (close/minimise/zoom) occupy from the window's
/// left edge at their default position: roughly 70-78px; 78 leaves a small margin.
const MAC_TRAFFIC_LIGHTS_INSET: f32 = 78.;

/// The spacer's own width: the inset minus the bar padding and the gap that
/// follows the spacer, so the first real item starts at `MAC_TRAFFIC_LIGHTS_INSET`.
const MAC_TRAFFIC_LIGHTS_SPACER: f32 = MAC_TRAFFIC_LIGHTS_INSET - BAR_PAD - BAR_GAP;

/// The empty stretch of the titlebar: the window drag area.
///
/// The empty area of the bar moves the window; a double-click toggles
/// maximise, a right-click opens the system window menu. Buttons and other
/// controls sit beside it, so pressing them never starts a window move.
///
/// On Windows `start_window_move` is a no-op and the window has no native title
/// bar, so the drag is handed to the OS instead: marking the stretch as a
/// [`WindowControlArea::Drag`] makes the Windows hit-test report `HTCAPTION`,
/// which gives native move, Aero Snap, double-click-maximise and the system
/// menu for free. Linux keeps the explicit handlers below.
pub fn titlebar_fill() -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .when(cfg!(target_os = "windows"), |d| {
            d.window_control_area(WindowControlArea::Drag)
        })
        .on_mouse_down(MouseButton::Left, move |event, window, _| {
            if event.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
        .on_mouse_down(MouseButton::Right, |event, window, _| {
            window.show_window_menu(event.position);
        })
}

/// Whether the dedicated top strip (menu bar, title, window buttons) exists on
/// a platform. Windows and Linux have it; macOS has the native menu bar and
/// traffic lights instead.
fn strip_shown(windows: bool, linux: bool) -> bool {
    windows || linux
}

/// Whether the toolbar itself ends with the minimise/maximise/close buttons:
/// only with client-side decorations and no strip, which holds the buttons
/// whenever it is shown. macOS reports `Server` decorations (the native
/// traffic lights cover it), as does Windows.
fn toolbar_has_controls(client: bool, strip: bool) -> bool {
    client && !strip
}

/// Whether the strip carries the window buttons: Windows always (no native
/// title bar), Linux only with client-side decorations (otherwise the
/// compositor draws its own).
fn strip_has_controls(windows: bool, client: bool) -> bool {
    windows || client
}

/// Whether the toolbar itself ends with the window buttons.
pub fn inline_window_controls(window: &Window) -> bool {
    let client = matches!(window.window_decorations(), Decorations::Client { .. });
    toolbar_has_controls(client, uses_title_strip())
}

/// Whether to show the dedicated top strip above the toolbar.
///
/// It holds the menu bar and gives a wide drag area (the toolbar is too packed
/// to grab), like Fork's.
pub fn uses_title_strip() -> bool {
    strip_shown(
        cfg!(target_os = "windows"),
        cfg!(any(target_os = "linux", target_os = "freebsd")),
    )
}

/// The height of the top strip.
const STRIP: Pixels = px(30.);

/// The window buttons at the strip's right end, when the platform wants them.
#[derive(IntoElement)]
struct StripControls;

impl RenderOnce for StripControls {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let client = matches!(window.window_decorations(), Decorations::Client { .. });
        div().flex_none().h_full().when(
            strip_has_controls(cfg!(target_os = "windows"), client),
            |d| d.child(WindowControls::new("window-controls").height(STRIP)),
        )
    }
}

/// The slim strip shown above the toolbar on Windows and Linux: the menu bar at
/// the left, the window title centred in the draggable stretch after it, the
/// window buttons at the right end. Call it only when [`uses_title_strip`] is
/// true.
pub fn title_strip(title: SharedString, cx: &App) -> Div {
    let colors = cx.theme().colors;
    div()
        .h(STRIP)
        .w_full()
        .flex_none()
        .flex()
        .items_center()
        .bg(colors.bg)
        .border_b_1()
        .border_color(colors.border)
        .child(crate::menu_bar::MenuBar)
        .child(
            titlebar_fill()
                .flex()
                .items_center()
                .justify_center()
                .text_size(FS_BASE)
                .text_color(colors.muted)
                .child(div().truncate().child(title)),
        )
        .child(StripControls)
}

/// Appends the window controls when the toolbar draws its own title bar end
/// (Linux client-side decorations).
pub fn titlebar_end(bar: Div, client: bool) -> Div {
    if client {
        // Never shrink: the three buttons must stay fully visible at the
        // minimum window width.
        bar.child(
            div()
                .flex_none()
                .child(WindowControls::new("window-controls")),
        )
    } else {
        bar
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prune_dialog(window, cx);
        let decorations = window.window_decorations();
        // Sent on every frame (the backend dedups): the frame's padding has to
        // match the inset before the layout runs.
        window.set_client_inset(INSET);

        let colors = cx.theme().colors;
        let (client, tiling) = match decorations {
            Decorations::Server => (false, Tiling::default()),
            Decorations::Client { tiling } => (true, tiling),
        };

        let body = match &self.content {
            Content::Empty => div().size_full().into_any_element(),
            Content::Welcome(view) => view.clone().into_any_element(),
            Content::Repository(view) => view.clone().into_any_element(),
            Content::Project(session) => session.clone().into_any_element(),
        };
        let settings = self.settings.clone();

        // The padded backdrop holds the shadow and the resize band. With
        // server-side decorations the system draws the frame instead, so it
        // gets no padding, border, radius or shadow of ours.
        let mut backdrop = div().size_full().bg(gpui::transparent_black());
        if client {
            backdrop = backdrop
                .when(!(tiling.top || tiling.right), |d| d.rounded_tr(R_WINDOW))
                .when(!(tiling.top || tiling.left), |d| d.rounded_tl(R_WINDOW))
                .when(!(tiling.bottom || tiling.right), |d| d.rounded_br(R_WINDOW))
                .when(!(tiling.bottom || tiling.left), |d| d.rounded_bl(R_WINDOW))
                .when(!tiling.top, |d| d.pt(INSET))
                .when(!tiling.bottom, |d| d.pb(INSET))
                .when(!tiling.left, |d| d.pl(INSET))
                .when(!tiling.right, |d| d.pr(INSET))
                .on_mouse_move(
                    cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                        let size = window.window_bounds().get_bounds().size;
                        let edge = resize_edge(event.position, INSET, size, tiling);
                        if edge != this.last_resize_edge {
                            this.last_resize_edge = edge;
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_down(MouseButton::Left, move |event, window, _| {
                    let size = window.window_bounds().get_bounds().size;
                    if let Some(edge) = resize_edge(event.position, INSET, size, tiling) {
                        window.start_window_resize(edge);
                    }
                })
                .child(resize_cursor(tiling));
        }

        let mut frame = div()
            .id("window-frame")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .cursor(CursorStyle::Arrow)
            .bg(colors.bg)
            .text_color(colors.text)
            .font(ui::fonts::ui_font())
            .text_size(FS_BASE)
            .on_mouse_move(cx.listener(|this, _: &MouseMoveEvent, _, cx| {
                // The frame covers the whole padded area, so this is where the
                // pointer leaves the resize band. Forget the edge so that
                // re-entering the band repaints and restores the resize cursor.
                cx.stop_propagation();
                if this.last_resize_edge.take().is_some() {
                    cx.notify();
                }
            }));
        if client {
            frame = frame
                .border_color(colors.border)
                .when(!tiling.top, |d| d.border_t_1())
                .when(!tiling.bottom, |d| d.border_b_1())
                .when(!tiling.left, |d| d.border_l_1())
                .when(!tiling.right, |d| d.border_r_1())
                .when(!(tiling.top || tiling.right), |d| d.rounded_tr(R_WINDOW))
                .when(!(tiling.top || tiling.left), |d| d.rounded_tl(R_WINDOW))
                .when(!(tiling.bottom || tiling.right), |d| d.rounded_br(R_WINDOW))
                .when(!(tiling.bottom || tiling.left), |d| d.rounded_bl(R_WINDOW))
                .when(!tiling.is_tiled(), |d| d.shadow(cx.theme().pop_shadow()));
        }

        let content = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(body);
        let content = if let Some(settings) = settings {
            content.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(32.))
                    .bg(colors.overlay)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.close_settings(window, cx);
                        }),
                    )
                    .child(
                        div()
                            .w_full()
                            .max_w(px(1080.))
                            .h_full()
                            .max_h(px(760.))
                            .rounded(R_WINDOW)
                            .overflow_hidden()
                            .border_1()
                            .border_color(colors.border)
                            .shadow(cx.theme().pop_shadow())
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(settings),
                    ),
            )
        } else {
            content
        };
        let frame = frame
            .child(content)
            // Menus, dialogs and toasts live inside the frame, above the
            // content, so they cannot spill over the window's shadow band.
            .child(ui::overlay::render_overlays(window, cx));

        let root = backdrop.child(frame);

        // Fallback for the repository shortcuts: when nothing holds the focus,
        // the dispatch path is the window root only and the content view's own
        // handlers never run. When the focus is inside the repository view its
        // handler runs first and stops propagation, so nothing toggles twice.
        let root = root
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.with_repository(cx, |view, cx| view.toggle_sidebar(cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleDetails, _, cx| {
                this.with_repository(cx, |view, cx| view.toggle_details(cx));
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if let Some(handle) = this.with_repository(cx, |view, _| view.search_focus()) {
                    window.focus(&handle, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenRepoSwitcher, window, cx| {
                this.open_repo_switcher(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenBranchSwitcher, window, cx| {
                this.with_repository(cx, |view, cx| view.open_branch_menu(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenWorktreeSwitcher, window, cx| {
                this.with_repository(cx, |view, cx| view.open_worktree_switcher(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenRepositoryDialog, window, cx| {
                this.open_repository_dialog(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PullBranch, window, cx| {
                this.with_repository(cx, |view, cx| view.pull_branch(window, cx));
            }))
            .on_action(cx.listener(|this, _: &PushBranch, window, cx| {
                this.with_repository(cx, |view, cx| view.push_branch(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenCloneDialog, window, cx| {
                this.open_clone_dialog(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewProject, window, cx| {
                this.new_project_dialog(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenProjectFolder, window, cx| {
                this.open_project_folder(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SwitchProject, window, cx| {
                this.open_project_picker(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenProjectOverview, window, cx| {
                if let Content::Project(session) = &this.content {
                    ProjectSession::request_overview(&session.downgrade(), true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FetchAllRepos, window, cx| {
                this.project_bulk(BulkKind::Fetch, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PullAllRepos, window, cx| {
                this.project_bulk(BulkKind::Pull, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PushAllRepos, window, cx| {
                this.project_bulk(BulkKind::Push, window, cx);
            }))
            .on_action(cx.listener(|this, _: &AddRepositoryToProject, window, cx| {
                this.project_action(ProjectAction::AddRepo, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RescanProjectFolder, window, cx| {
                this.project_action(ProjectAction::Rescan, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameProject, window, cx| {
                this.project_action(ProjectAction::Rename, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseProject, window, cx| {
                this.project_action(ProjectAction::Close, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoveProject, window, cx| {
                this.project_action(ProjectAction::RemoveProject, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenPalette, window, cx| {
                // The palette searches the open repository; settings cover it.
                if this.settings.is_none() {
                    this.with_repository(cx, |view, cx| view.open_palette(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_settings(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowAbout, window, cx| {
                crate::about_dialog::open(git_label(&this.git), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ShowKeyboardShortcuts, window, cx| {
                this.open_settings_at(Page::Keybindings, window, cx);
            }))
            .on_action(cx.listener(|_, _: &OpenReleaseNotes, _, cx| {
                cx.open_url(&crate::update_check::release_notes_url());
            }))
            .on_action(cx.listener(|_, _: &OpenIssueTracker, _, cx| {
                cx.open_url(&crate::update_check::issue_tracker_url());
            }))
            .on_action(cx.listener(|_, _: &CheckForUpdates, window, cx| {
                crate::update_check::check_now(window.window_handle(), cx);
            }))
            .on_action(cx.listener(|this, _: &OpenGitSettings, window, cx| {
                this.open_settings_at(Page::Git, window, cx);
            }))
            .on_action(cx.listener(|_, _: &CloseWindow, window, _| {
                window.remove_window();
            }))
            .on_action(cx.listener(|_, _: &MinimizeWindow, window, _| {
                window.minimize_window();
            }))
            .on_action(cx.listener(|_, _: &ZoomWindow, window, _| {
                window.zoom_window();
            }))
            .on_action(cx.listener(|this, _: &NextProjectRepo, window, cx| {
                this.cycle_project_repo(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevProjectRepo, window, cx| {
                this.cycle_project_repo(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseRepository, window, cx| {
                if matches!(this.content, Content::Repository(_) | Content::Project(_)) {
                    this.show_welcome(window, cx);
                }
            }));

        ui::focus::track_pointer(ui::actions::tab_navigation(root))
    }
}

/// The cursor for the resize band: one shape per edge or corner.
fn resize_cursor(tiling: Tiling) -> impl IntoElement {
    canvas(
        |_bounds, window, _| {
            window.insert_hitbox(
                Bounds::new(
                    point(px(0.), px(0.)),
                    window.window_bounds().get_bounds().size,
                ),
                HitboxBehavior::Normal,
            )
        },
        move |_bounds, hitbox, window, _| {
            let mouse = window.mouse_position();
            let size = window.window_bounds().get_bounds().size;
            let Some(edge) = resize_edge(mouse, INSET, size, tiling) else {
                return;
            };
            window.set_cursor_style(
                match edge {
                    ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
                    ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
                    ResizeEdge::TopLeft | ResizeEdge::BottomRight => {
                        CursorStyle::ResizeUpLeftDownRight
                    }
                    ResizeEdge::TopRight | ResizeEdge::BottomLeft => {
                        CursorStyle::ResizeUpRightDownLeft
                    }
                },
                &hitbox,
            );
        },
    )
    .size_full()
    .absolute()
}

/// The edge or corner under `pos`, only within the inset band and only for
/// edges the window manager has not tiled (Zed's CSD does the same): a
/// maximised window must not start a resize from a click near its edge.
fn resize_edge(
    pos: Point<Pixels>,
    inset: Pixels,
    size: gpui::Size<Pixels>,
    tiling: Tiling,
) -> Option<ResizeEdge> {
    let top = !tiling.top && pos.y < inset;
    let bottom = !tiling.bottom && pos.y > size.height - inset;
    let left = !tiling.left && pos.x < inset;
    let right = !tiling.right && pos.x > size.width - inset;
    if top && left {
        Some(ResizeEdge::TopLeft)
    } else if top && right {
        Some(ResizeEdge::TopRight)
    } else if top {
        Some(ResizeEdge::Top)
    } else if bottom && left {
        Some(ResizeEdge::BottomLeft)
    } else if bottom && right {
        Some(ResizeEdge::BottomRight)
    } else if bottom {
        Some(ResizeEdge::Bottom)
    } else if left {
        Some(ResizeEdge::Left)
    } else if right {
        Some(ResizeEdge::Right)
    } else {
        None
    }
}

/// The status bar's git label: the version and source, or why there is none.
pub fn git_label(git: &Result<Arc<Git>, Arc<Error>>) -> SharedString {
    match git {
        Ok(git) => format!("git {} · {}", git.version(), git.source()).into(),
        Err(error) => match error.class() {
            git_core::ErrorClass::GitTooOld { found, .. } => {
                ui::t!("repo.git.too_old", version = found)
            }
            _ => ui::t!("repo.git.not_found"),
        },
    }
}

/// The informational tooltip of the git label: version, source and
/// executable path, or the failure title when git is unusable.
pub fn git_tooltip(git: &Result<Arc<Git>, Arc<Error>>) -> SharedString {
    match git {
        Ok(git) => format!(
            "git {} · {} · {}",
            git.version(),
            git.source(),
            git.path().display()
        )
        .into(),
        Err(error) => crate::history_state::Failure::from_error(error).title(),
    }
}

/// The last path component, for the titlebar.
///
/// Purely textual on purpose: this runs on the UI thread while the repository
/// opens. Recent roots are stored canonical, so there is nothing to resolve.
pub fn repo_name(path: &Path) -> SharedString {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_exists_on_windows_and_linux_only() {
        assert!(strip_shown(true, false));
        assert!(strip_shown(false, true));
        assert!(!strip_shown(false, false));
    }

    #[test]
    fn window_buttons_live_in_exactly_one_place() {
        // (windows, linux, mac) x client decorations
        for (windows, linux) in [(true, false), (false, true), (false, false)] {
            for client in [false, true] {
                let strip = strip_shown(windows, linux);
                let in_strip = strip && strip_has_controls(windows, client);
                let in_toolbar = toolbar_has_controls(client, strip);
                assert!(!(in_strip && in_toolbar), "{windows} {linux} {client}");
            }
        }
        // Linux with client decorations: buttons in the strip, none in the toolbar.
        assert!(strip_has_controls(false, true));
        assert!(!toolbar_has_controls(true, true));
        // Linux with server decorations: the compositor draws them.
        assert!(!strip_has_controls(false, false));
        // Windows reports server decorations but still needs its own buttons.
        assert!(strip_has_controls(true, false));
        // macOS: no strip, native lights, nothing inline.
        assert!(!toolbar_has_controls(false, false));
    }
    use gpui::{px, size};

    #[test]
    fn resize_edges_cover_the_band_and_corners() {
        let size = size(px(100.), px(50.));
        let untiled = Tiling::default();
        assert_eq!(
            resize_edge(point(px(1.), px(1.)), INSET, size, untiled),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            resize_edge(point(px(99.), px(1.)), INSET, size, untiled),
            Some(ResizeEdge::TopRight)
        );
        assert_eq!(
            resize_edge(point(px(50.), px(1.)), INSET, size, untiled),
            Some(ResizeEdge::Top)
        );
        assert_eq!(
            resize_edge(point(px(1.), px(25.)), INSET, size, untiled),
            Some(ResizeEdge::Left)
        );
        assert_eq!(
            resize_edge(point(px(99.), px(49.)), INSET, size, untiled),
            Some(ResizeEdge::BottomRight)
        );
        assert_eq!(
            resize_edge(point(px(50.), px(25.)), INSET, size, untiled),
            None
        );
    }

    #[test]
    fn a_tiled_window_has_no_resize_edges() {
        let size = size(px(100.), px(50.));
        // Maximised: every edge belongs to the window manager.
        let tiled = Tiling {
            top: true,
            bottom: true,
            left: true,
            right: true,
        };
        for pos in [
            point(px(1.), px(1.)),
            point(px(99.), px(1.)),
            point(px(50.), px(1.)),
            point(px(1.), px(25.)),
            point(px(99.), px(25.)),
            point(px(99.), px(49.)),
        ] {
            assert_eq!(resize_edge(pos, INSET, size, tiled), None, "{pos:?}");
        }
        // Snapped to the left: the tiled side and its corners are dead, the
        // others still resize.
        let left = Tiling {
            left: true,
            ..Tiling::default()
        };
        assert_eq!(resize_edge(point(px(1.), px(25.)), INSET, size, left), None);
        assert_eq!(
            resize_edge(point(px(1.), px(1.)), INSET, size, left),
            Some(ResizeEdge::Top),
            "the tiled left edge is dead, the untiled top still resizes"
        );
        assert_eq!(
            resize_edge(point(px(99.), px(25.)), INSET, size, left),
            Some(ResizeEdge::Right)
        );
        assert_eq!(
            resize_edge(point(px(99.), px(49.)), INSET, size, left),
            Some(ResizeEdge::BottomRight)
        );
    }

    #[gpui::test]
    fn the_settings_action_opens_the_pages_and_escape_returns(cx: &mut gpui::TestAppContext) {
        use gpui::{
            point, size, Bounds, VisualTestContext, WindowBackgroundAppearance, WindowBounds,
            WindowDecorations, WindowOptions,
        };

        cx.update(ui::init).expect("ui::init");
        let handle = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(1200.), px(800.)),
                    ))),
                    window_decorations: Some(WindowDecorations::Client),
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                },
                |window, cx| {
                    cx.new(|cx| {
                        Workspace::new(
                            None,
                            Err(Arc::new(Error::PathNotFound {
                                path: PathBuf::from("/nonexistent"),
                            })),
                            GitChoice::Auto,
                            window,
                            cx,
                        )
                    })
                },
            )
            .expect("open window")
        });
        let mut cx = VisualTestContext::from_window(handle.into(), cx);
        cx.run_until_parked();
        cx.update(|window, _| window.activate_window());
        assert!(
            cx.debug_bounds("welcome-view").is_some() || cx.debug_bounds("recent-filter").is_some(),
            "the welcome screen did not render"
        );

        cx.update(|window, cx| window.dispatch_action(Box::new(OpenSettings), cx));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("settings-view").is_some(),
            "Ctrl , did not open Settings"
        );
        assert!(
            cx.debug_bounds("settings-page-General").is_some(),
            "the General page is not the first one"
        );
        for selector in [
            "settings-nav-Appearance",
            "settings-nav-Git",
            "settings-nav-Ssh",
            "settings-nav-Keybindings",
            "settings-nav-Diff",
            "settings-nav-Identity",
        ] {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "the {selector} page is missing from the navigation"
            );
        }

        let git = cx.debug_bounds("settings-nav-Git").expect("Git nav");
        cx.simulate_click(git.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("settings-page-Git").is_some(),
            "clicking Git did not switch the page"
        );

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("settings-view").is_none(),
            "Escape did not leave Settings"
        );
        assert!(
            cx.debug_bounds("recent-filter").is_some(),
            "closing Settings did not bring the welcome screen back"
        );
    }

    #[test]
    fn repo_name_is_the_last_component() {
        assert_eq!(repo_name(Path::new("/home/user/gitwarp")), "gitwarp");
        assert_eq!(repo_name(Path::new("/")), "/");
        // No canonicalize on the UI thread: the name is read off the text.
        assert_eq!(
            repo_name(Path::new("/home/user/../user/gitwarp")),
            "gitwarp"
        );
        assert_eq!(repo_name(Path::new("/does/not/exist/notes")), "notes");
        assert_eq!(repo_name(Path::new(".")), ".");
    }
}
