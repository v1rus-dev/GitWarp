//! The content of a project window: the repositories of one project, one of
//! them shown, the others parked.
//!
//! A [`ProjectSession`] keeps up to [`MAX_LIVE_VIEWS`] live
//! [`RepositoryView`]s, so going back to a repository is instant and keeps its
//! History selection, scroll and dialogs. Only the shown view works in the
//! background: switching parks the old one (no watcher, fetch loop or CI
//! timer) and resumes the new one, which then catches up on what it missed.
//! A view beyond the cap is dropped, least recently used first, and rebuilt on
//! the next visit.
//!
//! Re-entrancy: the panel, the dropdown and the shortcut run inside the shown
//! view's own handlers, so the only way in is [`ProjectSession::request_switch`],
//! which always defers the actual switch to the end of the effect cycle.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, point, px, size, App, AppContext, Bounds, Context, Entity, InteractiveElement,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled,
    Subscription, WeakEntity, Window,
};

use git_core::{Error, Git};
use ui::metrics::{FONT_UI, FS_BASE, FS_SM, R_SM, STATUS};
use ui::theme::ActiveTheme;
use ui::{menu, toast, Button, Icon, IconName, ToastKind, Tooltip};

use crate::project_panel::{
    self, project_window_title, strip_title, CallbackFn, PanelRow, ProjectChrome, SwitchFn,
};
use crate::projects::{self, ProjectRecord, RemoveRepoError};
use crate::repo_view::RepositoryView;
use crate::workspace::{
    git_label, git_tooltip, inline_window_controls, repo_name, title_strip, titlebar_end,
    titlebar_fill, uses_title_strip, window_titlebar, Workspace,
};

/// The most repositories of a project that stay built at once.
pub(crate) const MAX_LIVE_VIEWS: usize = 8;

/// What the window shows.
enum Active {
    /// Before the folders were looked at, or while another repository is
    /// being looked at to be shown.
    Pending,
    Repo(PathBuf),
    /// The folder is gone: no view is built for it.
    Missing(PathBuf),
}

/// What the file system says about a repository of the project.
struct Probe {
    missing: bool,
    branch: Option<String>,
}

/// Reads the folder; runs off the UI thread.
fn probe(path: &Path) -> Probe {
    let missing = !path.is_dir();
    Probe {
        missing,
        branch: if missing {
            None
        } else {
            projects::repo_branch(path)
        },
    }
}

/// A built repository view and when it was shown last.
struct LiveView {
    path: PathBuf,
    view: Entity<RepositoryView>,
    /// From the session's counter: bigger is more recent.
    last_used: u64,
}

pub(crate) struct ProjectSession {
    /// A copy of the stored record, replaced when the settings change.
    record: ProjectRecord,
    views: Vec<LiveView>,
    active: Active,
    panel_collapsed: bool,
    max_live: usize,
    /// Bumped per switch request, so only the newest folder check is applied.
    generation: u64,
    /// The counter behind [`LiveView::last_used`].
    tick: u64,
    probes: HashMap<PathBuf, Probe>,
    git: Result<Arc<Git>, Arc<Error>>,
    workspace: WeakEntity<Workspace>,
    /// The titlebar button's bounds while the missing-folder state shows its own.
    repo_bounds: Rc<Cell<Option<Bounds<gpui::Pixels>>>>,
    _settings: Subscription,
}

impl ProjectSession {
    /// Opens the project at the repository it was used at last (else its
    /// first one). The folders are looked at off the UI thread first.
    pub(crate) fn new(
        record: ProjectRecord,
        git: Result<Arc<Git>, Arc<Error>>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = cx.observe_global_in::<crate::AppSettings>(window, |this, window, cx| {
            this.settings_changed(window, cx);
        });
        let target = record.open_target().map(Path::to_path_buf);
        let paths: Vec<PathBuf> = record.repos.iter().map(|repo| repo.path.clone()).collect();
        let this = Self {
            record,
            views: Vec::new(),
            active: Active::Pending,
            panel_collapsed: false,
            max_live: MAX_LIVE_VIEWS,
            generation: 0,
            tick: 0,
            probes: HashMap::new(),
            git,
            workspace,
            repo_bounds: Rc::new(Cell::new(None)),
            _settings: settings,
        };
        cx.spawn_in(window, async move |this, cx| {
            let probes = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let probe = probe(&path);
                            (path, probe)
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.probes = probes;
                match target {
                    Some(target) => this.activate(target, window, cx),
                    None => cx.notify(),
                }
            })
            .ok();
        })
        .detach();
        this
    }

    /// Whether `path` is one of the project's repositories.
    pub(crate) fn has_repo(&self, path: &Path) -> bool {
        self.record.repos.iter().any(|repo| repo.path == path)
    }

    /// The shown repository's view; `None` while nothing is shown or the
    /// folder is missing.
    pub(crate) fn active_view(&self) -> Option<Entity<RepositoryView>> {
        let Active::Repo(path) = &self.active else {
            return None;
        };
        self.live(path).map(|live| live.view.clone())
    }

    fn live(&self, path: &Path) -> Option<&LiveView> {
        self.views.iter().find(|live| live.path == path)
    }

    /// The repository the window shows (also a missing one).
    fn current_path(&self) -> Option<&Path> {
        match &self.active {
            Active::Repo(path) | Active::Missing(path) => Some(path),
            Active::Pending => None,
        }
    }

    /// Asks to show the repository at `path`. The switch itself always runs
    /// deferred: this is called from handlers of the shown view, which is
    /// being updated then.
    pub(crate) fn request_switch(
        session: &WeakEntity<Self>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = session.clone();
        window.defer(cx, move |window, cx| {
            session
                .update(cx, |session, cx| session.switch_requested(path, window, cx))
                .ok();
        });
    }

    /// Runs a requested switch, unless a dialog or menu is open over the
    /// window (its owner would lose its target).
    fn switch_requested(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if ui::overlay::layer_count(window, cx) > 0 || !self.has_repo(&path) {
            return;
        }
        if matches!(&self.active, Active::Repo(current) if *current == path) {
            return;
        }
        self.begin_switch(path, window, cx);
    }

    /// Shows `path` at once when its view is built; else looks at the folder
    /// off the UI thread first.
    fn begin_switch(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        if self.live(&path).is_some() {
            self.activate(path, window, cx);
            return;
        }
        let generation = self.generation;
        cx.spawn_in(window, async move |this, cx| {
            let folder = path.clone();
            let probed = cx
                .background_executor()
                .spawn(async move { probe(&folder) })
                .await;
            this.update_in(cx, |this, window, cx| {
                // Another switch was asked for, or the repository left the
                // project, meanwhile.
                if generation != this.generation || !this.has_repo(&path) {
                    return;
                }
                this.probes.insert(path.clone(), probed);
                this.activate(path, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Parks the shown view and shows `path`: its built view, a new one, or
    /// the missing-folder state.
    fn activate(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if let Active::Repo(old) = &self.active {
            if *old != path {
                if let Some(live) = self.live(old) {
                    let view = live.view.clone();
                    view.update(cx, |view, cx| view.park(window, cx));
                }
            }
        }
        let missing = self.probes.get(&path).is_some_and(|probe| probe.missing);
        if missing {
            // The folder vanished while the view was parked.
            self.views.retain(|live| live.path != path);
            self.active = Active::Missing(path.clone());
            self.push_chrome(cx);
        } else {
            self.tick += 1;
            let tick = self.tick;
            let view = match self.views.iter_mut().find(|live| live.path == path) {
                Some(live) => {
                    live.last_used = tick;
                    live.view.clone()
                }
                None => {
                    let git = self.git.clone();
                    let workspace = self.workspace.clone();
                    let opened = path.clone();
                    // Repositories of a project do not go to Recent.
                    let view =
                        cx.new(|cx| RepositoryView::new(opened, git, workspace, false, window, cx));
                    self.views.push(LiveView {
                        path: path.clone(),
                        view: view.clone(),
                        last_used: tick,
                    });
                    view
                }
            };
            self.active = Active::Repo(path.clone());
            self.push_chrome(cx);
            view.update(cx, |view, cx| view.resume(window, cx));
            self.evict(cx);
            let focus = view.read(cx).focus_handle();
            window.focus(&focus, cx);
        }
        let id = self.record.id.clone();
        let remembered = path.clone();
        crate::update_settings(cx, |settings| {
            projects::set_last_repo(
                &mut settings.projects,
                &id,
                &remembered,
                crate::history_view::unix_now(),
            );
        });
        window.set_window_title(&project_window_title(&self.record.name, &repo_name(&path)));
        cx.notify();
    }

    /// Drops the least recently used parked views beyond the cap. A view with
    /// a running job or an open dialog is kept (the cap is exceeded for a
    /// while): a network job cannot be cancelled, so its outcome would
    /// vanish. The next switch tries again.
    fn evict(&mut self, cx: &App) {
        while self.views.len() > self.max_live {
            let current = self.current_path().map(Path::to_path_buf);
            let victim = self
                .views
                .iter()
                .enumerate()
                .filter(|(_, live)| {
                    Some(&live.path) != current.as_ref() && live.view.read(cx).is_evictable(cx)
                })
                .min_by_key(|(_, live)| live.last_used)
                .map(|(index, _)| index);
            match victim {
                Some(index) => {
                    self.views.remove(index);
                }
                None => break,
            }
        }
    }

    /// What the views and the missing-folder state draw.
    fn chrome(&self, cx: &mut Context<Self>) -> ProjectChrome {
        let rows = self
            .record
            .repos
            .iter()
            .map(|repo| {
                let probe = self.probes.get(&repo.path);
                let live_branch = self
                    .live(&repo.path)
                    .and_then(|live| live.view.read(cx).current_branch(cx));
                let branch = live_branch.or_else(|| probe.and_then(|probe| probe.branch.clone()));
                PanelRow {
                    path: repo.path.clone(),
                    name: repo_name(&repo.path),
                    branch: branch.map(SharedString::from),
                    missing: probe.is_some_and(|probe| probe.missing),
                }
            })
            .collect();
        let weak = cx.weak_entity();
        let switch_weak = weak.clone();
        let switch: SwitchFn = Rc::new(move |path, window, cx| {
            ProjectSession::request_switch(&switch_weak, path, window, cx);
        });
        let toggle_collapsed: CallbackFn = Rc::new(move |_, cx| {
            weak.update(cx, |session, cx| session.toggle_collapsed(cx))
                .ok();
        });
        ProjectChrome {
            name: self.record.name.clone().into(),
            folder: self.record.folder.clone(),
            rows,
            current: self
                .current_path()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            collapsed: self.panel_collapsed,
            switch,
            toggle_collapsed,
        }
    }

    /// Hands every built view the current project snapshot.
    fn push_chrome(&mut self, cx: &mut Context<Self>) {
        let chrome = self.chrome(cx);
        let views: Vec<Entity<RepositoryView>> =
            self.views.iter().map(|live| live.view.clone()).collect();
        for view in views {
            let chrome = chrome.clone();
            view.update(cx, |view, cx| view.set_project(Some(chrome), cx));
        }
    }

    fn toggle_collapsed(&mut self, cx: &mut Context<Self>) {
        self.panel_collapsed = !self.panel_collapsed;
        self.push_chrome(cx);
        cx.notify();
    }

    /// The settings changed: follow what happened to this project's record
    /// (a rename, repositories added or removed, the project deleted).
    fn settings_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let stored = crate::welcome_projects::with_projects(cx, |projects| {
            projects.iter().find(|project| project.id == id).cloned()
        });
        let Some(stored) = stored else {
            self.project_deleted(window, cx);
            return;
        };
        if stored == self.record {
            return;
        }
        let shown_changed = stored.name != self.record.name
            || stored.folder != self.record.folder
            || stored.repos != self.record.repos;
        let removed: Vec<PathBuf> = self
            .record
            .repos
            .iter()
            .filter(|repo| !stored.repos.contains(repo))
            .map(|repo| repo.path.clone())
            .collect();
        let added: Vec<PathBuf> = stored
            .repos
            .iter()
            .filter(|repo| !self.record.repos.contains(repo))
            .map(|repo| repo.path.clone())
            .collect();
        self.record = stored;
        if !shown_changed {
            return;
        }
        let active_removed = self
            .current_path()
            .is_some_and(|current| removed.iter().any(|path| path == current));
        self.views.retain(|live| !removed.contains(&live.path));
        for path in &removed {
            self.probes.remove(path);
        }
        if active_removed {
            self.active = Active::Pending;
            if let Some(target) = self.record.open_target().map(Path::to_path_buf) {
                self.begin_switch(target, window, cx);
            }
        }
        if !added.is_empty() {
            self.probe_added(added, window, cx);
        }
        self.push_chrome(cx);
        if let Some(path) = self.current_path().map(Path::to_path_buf) {
            window.set_window_title(&project_window_title(&self.record.name, &repo_name(&path)));
        }
        cx.notify();
    }

    /// Reads the folders of repositories added from another window, for the
    /// panel's branch and warning.
    fn probe_added(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let probes = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let probe = probe(&path);
                            (path, probe)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            this.update(cx, |this, cx| {
                for (path, probe) in probes {
                    if this.has_repo(&path) {
                        this.probes.insert(path, probe);
                    }
                }
                this.push_chrome(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The project was removed (from another window): back to Welcome.
    fn project_deleted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| workspace.show_welcome(window, cx))
                .ok();
        });
    }

    /// Replaces the git handle and rebuilds every view (the old ones hold the
    /// old handle): the shown repository starts over, the others are built
    /// again when visited.
    pub(crate) fn rebuild(
        &mut self,
        git: Result<Arc<Git>, Arc<Error>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git = git;
        let target = self
            .current_path()
            .map(Path::to_path_buf)
            .or_else(|| self.record.open_target().map(Path::to_path_buf));
        // Dropping a view stops its loops; nothing is parked first.
        self.views.clear();
        self.active = Active::Pending;
        if let Some(target) = target {
            self.begin_switch(target, window, cx);
        }
        cx.notify();
    }

    /// Opens the repository dropdown: the shown view's own, or the session's
    /// for a missing folder.
    pub(crate) fn open_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_view() {
            view.update(cx, |view, cx| view.open_repo_menu(window, cx));
            return;
        }
        if !matches!(self.active, Active::Missing(_)) {
            return;
        }
        let chrome = self.chrome(cx);
        let recent = project_panel::recent_repos(cx);
        let entries = project_panel::switcher_entries(&chrome, None, &recent, &self.workspace);
        let anchor = self
            .repo_bounds
            .get()
            .unwrap_or_else(|| Bounds::new(point(px(0.), px(0.)), size(px(200.), px(28.))));
        menu::open_dropdown(anchor, entries, window, cx);
    }

    /// "Remove from project" of the missing-folder state. The settings change
    /// makes the session show the next repository.
    fn remove_missing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Active::Missing(path) = &self.active else {
            return;
        };
        let path = path.clone();
        let id = self.record.id.clone();
        let mut outcome = None;
        crate::update_settings(cx, |settings| {
            outcome = Some(projects::remove_repo(&mut settings.projects, &id, &path));
        });
        if outcome == Some(Err(RemoveRepoError::LastRepo)) {
            toast::show(
                ToastKind::Warn,
                ui::t!("projects.toast.last_repo"),
                window,
                cx,
            );
        }
    }

    /// The missing-folder state: the project's own titlebar, the panel to
    /// leave through, and the explanation in the centre.
    fn render_missing(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors;
        let client = inline_window_controls(window);
        let chrome = self.chrome(cx);
        let name = repo_name(&path);
        let weak = cx.weak_entity();
        let open = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
            weak.update(cx, |session, cx| session.open_switcher(window, cx))
                .ok();
        };
        let button = project_panel::titlebar_button(
            chrome.name.clone(),
            name.clone(),
            Some(200.),
            8.,
            crate::settings_ui::keybindings::key_cap(cx, "repo_switcher"),
            self.repo_bounds.clone(),
            open,
            colors,
        );
        let settings_workspace = self.workspace.clone();
        let bar = window_titlebar(window, cx)
            .child(button)
            .child(titlebar_fill())
            .child(
                div().flex_none().child(
                    Button::ghost("settings-button")
                        .icon_only(IconName::Gear)
                        .tooltip_kbd(
                            ui::t!("repo.toolbar.settings"),
                            ui::kbd::platform_label("Ctrl+,"),
                        )
                        .on_click(move |_, window, cx| {
                            settings_workspace
                                .update(cx, |workspace, cx| workspace.open_settings(window, cx))
                                .ok();
                        }),
                ),
            );
        let bar = titlebar_end(bar, client);
        let git_workspace = self.workspace.clone();
        let status = div()
            .h(STATUS)
            .w_full()
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(12.))
            .bg(colors.bg)
            .border_t_1()
            .border_color(colors.border)
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(div().flex_1())
            .child(
                div()
                    .id("status-git")
                    .h(px(20.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(R_SM)
                    .cursor_pointer()
                    .hover(move |this| this.bg(colors.hover))
                    .tooltip(Tooltip::text(git_tooltip(&self.git)))
                    .on_click(move |_, window, cx| {
                        git_workspace
                            .update(cx, |workspace, cx| {
                                workspace.open_settings_at(
                                    crate::settings_ui::Page::Git,
                                    window,
                                    cx,
                                )
                            })
                            .ok();
                    })
                    .child(Icon::new(IconName::Git).size(px(12.)).color(colors.muted))
                    .child(git_label(&self.git)),
            );
        let remove_weak = cx.weak_entity();
        let on_remove: CallbackFn = Rc::new(move |window, cx| {
            remove_weak
                .update(cx, |session, cx| session.remove_missing(window, cx))
                .ok();
        });
        let sidebar = div()
            .w(px(crate::settings::SIDEBAR_WIDTH_DEFAULT))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(colors.sidebar)
            .border_r_1()
            .border_color(colors.border)
            .child(project_panel::panel(
                &chrome,
                None,
                cx.theme().row_height,
                colors,
            ));
        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .child(project_panel::missing_state(
                name.clone(),
                &path,
                on_remove,
                colors,
            ));
        div()
            .id("project-missing")
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.bg)
            .text_color(colors.text)
            .font_family(FONT_UI)
            .text_size(FS_BASE)
            .when_some(uses_title_strip().then_some(()), |column, _| {
                column.child(title_strip(strip_title(&chrome.name, &name), cx))
            })
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .child(sidebar)
                    .child(main),
            )
            .child(status)
    }

    /// Lets tests pick a small cap.
    #[cfg(test)]
    pub(crate) fn set_max_live_for_test(&mut self, max: usize) {
        self.max_live = max;
    }

    /// The paths of the built views.
    #[cfg(test)]
    pub(crate) fn live_paths_for_test(&self) -> Vec<PathBuf> {
        self.views.iter().map(|live| live.path.clone()).collect()
    }

    /// The built view of `path`, if any.
    #[cfg(test)]
    pub(crate) fn view_for_test(&self, path: &Path) -> Option<Entity<RepositoryView>> {
        self.live(path).map(|live| live.view.clone())
    }

    /// Whether the window shows the missing-folder state.
    #[cfg(test)]
    pub(crate) fn shows_missing_for_test(&self) -> bool {
        matches!(self.active, Active::Missing(_))
    }
}

impl Render for ProjectSession {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        match &self.active {
            Active::Repo(path) => match self.live(path) {
                Some(live) => live.view.clone().into_any_element(),
                None => div().size_full().bg(colors.bg).into_any_element(),
            },
            Active::Missing(path) => {
                let path = path.clone();
                self.render_missing(path, window, cx).into_any_element()
            }
            Active::Pending => div().size_full().bg(colors.bg).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::repo_view::ParkState;
    use crate::test_support::{self, TempRepo};

    /// Commits `file` in `repo`.
    fn commit(repo: &Path, file: &str, message: &str) {
        std::fs::write(repo.join(file), message).expect("write the committed file");
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", message]] {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test User")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test User")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("git runs");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// A repository with two commits.
    fn repo(name: &str) -> TempRepo {
        let repo = TempRepo::new(name);
        commit(repo.path(), "a.txt", "one");
        commit(repo.path(), "b.txt", "two");
        repo
    }

    struct Window {
        cx: VisualTestContext,
        workspace: Entity<Workspace>,
        session: Entity<ProjectSession>,
        id: String,
    }

    /// Opens a project over `repos` and waits for the first one.
    fn open(repos: &[&TempRepo], cx: &mut TestAppContext) -> Window {
        let paths: Vec<PathBuf> = repos.iter().map(|repo| repo.path().to_path_buf()).collect();
        open_paths(&paths, cx)
    }

    fn open_paths(paths: &[PathBuf], cx: &mut TestAppContext) -> Window {
        let id = test_support::seed_project(cx, "web", paths);
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        let session = test_support::open_project(&workspace, &id, &mut cx);
        Window {
            cx,
            workspace,
            session,
            id,
        }
    }

    impl Window {
        fn switch(&mut self, path: &Path) {
            let weak = self.session.downgrade();
            let path = path.to_path_buf();
            self.cx
                .update(|window, cx| ProjectSession::request_switch(&weak, path, window, cx));
            self.cx.run_until_parked();
            self.cx.run_until_parked();
        }

        fn active(&mut self) -> Option<Entity<RepositoryView>> {
            self.session.read_with(&self.cx, |s, _| s.active_view())
        }

        fn active_path(&mut self) -> Option<PathBuf> {
            let view = self.active()?;
            Some(view.read_with(&self.cx, |view, _| view.path().to_path_buf()))
        }

        fn view(&mut self, path: &Path) -> Option<Entity<RepositoryView>> {
            self.session
                .read_with(&self.cx, |s, _| s.view_for_test(path))
        }

        fn park_state(&mut self, path: &Path) -> ParkState {
            let view = self.view(path).expect("the view is built");
            view.read_with(&self.cx, |view, _| view.park_state_for_test())
        }

        fn live(&mut self) -> Vec<PathBuf> {
            self.session
                .read_with(&self.cx, |s, _| s.live_paths_for_test())
        }

        fn recent(&mut self) -> usize {
            self.cx
                .update(|_, cx| cx.global::<crate::AppSettings>().settings.recent.len())
        }

        fn last_project(&mut self) -> Option<String> {
            self.cx.update(|_, cx| {
                cx.global::<crate::AppSettings>()
                    .settings
                    .last_project
                    .clone()
            })
        }
    }

    #[gpui::test]
    fn opening_a_project_shows_its_first_repository(cx: &mut TestAppContext) {
        let (a, b) = (repo("proj-a"), repo("proj-b"));
        let mut win = open(&[&a, &b], cx);
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
        assert_eq!(win.live(), vec![a.path().to_path_buf()]);
        assert_eq!(win.last_project(), Some(win.id.clone()));
        let repository = win
            .workspace
            .read_with(&win.cx, |w, _| w.repository_for_test());
        assert!(repository.is_none(), "a project is not a lone repository");
        let shown = win
            .cx
            .update(|_, cx| win.workspace.read(cx).active_repository_for_test(cx));
        assert_eq!(
            shown.map(|view| view.entity_id()),
            win.active().map(|view| view.entity_id()),
            "the workspace resolves to the session's active view"
        );
    }

    #[gpui::test]
    fn switching_keeps_the_same_view_and_its_selection(cx: &mut TestAppContext) {
        let (a, b) = (repo("keep-a"), repo("keep-b"));
        let mut win = open(&[&a, &b], cx);
        let view_a = win.active().expect("A is shown");
        let history = view_a.read_with(&win.cx, |view, _| view.history());
        // The list takes the keyboard; ↓ selects the second row.
        let focus = history.read_with(&win.cx, |h, _| h.list_focus());
        win.cx.update(|window, cx| window.focus(&focus, cx));
        win.cx.simulate_keystrokes("down");
        win.cx.run_until_parked();
        assert_eq!(history.read_with(&win.cx, |h, _| h.selected_row()), Some(1));

        win.switch(b.path());
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        win.switch(a.path());
        let again = win.active().expect("A is shown again");
        assert_eq!(again.entity_id(), view_a.entity_id(), "A was rebuilt");
        assert_eq!(
            history.read_with(&win.cx, |h, _| h.selected_row()),
            Some(1),
            "the selection of A was lost"
        );
    }

    #[gpui::test]
    fn a_parked_view_does_no_background_work(cx: &mut TestAppContext) {
        let (a, b) = (repo("park-a"), repo("park-b"));
        let mut win = open(&[&a, &b], cx);
        // The shown view fetches in the background and, once settled, watches.
        assert!(win.park_state(a.path()).active);
        assert!(win.park_state(a.path()).background_fetch);
        assert!(!win.park_state(a.path()).watch_root, "the watcher waits");
        win.cx.executor().advance_clock(Duration::from_millis(800));
        win.cx.run_until_parked();
        assert!(win.park_state(a.path()).watch_root, "settled, it watches");

        win.switch(b.path());
        let parked = win.park_state(a.path());
        assert!(!parked.active);
        assert!(!parked.background_fetch);
        assert!(!parked.watch_root);
        assert!(!parked.ci_timer);

        // The history's own redraws must not bring the watcher back.
        let view_a = win.view(a.path()).expect("A is parked, not dropped");
        let history = view_a.read_with(&win.cx, |view, _| view.history());
        history.update(&mut win.cx, |_, cx| cx.notify());
        win.cx.run_until_parked();
        win.cx.executor().advance_clock(Duration::from_secs(2));
        win.cx.run_until_parked();
        assert!(!win.park_state(a.path()).watch_root);

        // Back again: it fetches again and watches once settled.
        win.switch(a.path());
        let resumed = win.park_state(a.path());
        assert!(resumed.active && resumed.background_fetch);
        assert!(!resumed.watch_root, "quick switching starts no watcher");
        win.cx.executor().advance_clock(Duration::from_millis(800));
        win.cx.run_until_parked();
        assert!(win.park_state(a.path()).watch_root);
    }

    #[gpui::test]
    fn window_activation_does_nothing_on_a_parked_view(cx: &mut TestAppContext) {
        let (a, b) = (repo("act-a"), repo("act-b"));
        let mut win = open(&[&a, &b], cx);
        win.switch(b.path());
        let parked = win.view(a.path()).expect("A is parked");
        let shown = win.view(b.path()).expect("B is shown");
        let before = win.park_state(a.path()).check_generation;
        let shown_before = win.park_state(b.path()).check_generation;
        win.cx.update(|window, cx| {
            parked.update(cx, |view, cx| view.on_window_activated_for_test(window, cx));
            shown.update(cx, |view, cx| view.on_window_activated_for_test(window, cx));
        });
        win.cx.run_until_parked();
        assert_eq!(win.park_state(a.path()).check_generation, before);
        assert!(
            win.park_state(b.path()).check_generation > shown_before,
            "the shown view must still check on activation"
        );
    }

    #[gpui::test]
    fn the_least_recently_used_parked_view_is_dropped_at_the_cap(cx: &mut TestAppContext) {
        let (a, b, c) = (repo("lru-a"), repo("lru-b"), repo("lru-c"));
        let mut win = open(&[&a, &b, &c], cx);
        win.session
            .update(&mut win.cx, |s, _| s.set_max_live_for_test(2));
        win.switch(b.path());
        assert_eq!(win.live().len(), 2);
        win.switch(c.path());
        assert_eq!(
            win.live(),
            vec![b.path().to_path_buf(), c.path().to_path_buf()],
            "A was the least recently used"
        );
        // A comes back as a new view (and drops B, now the oldest parked one).
        win.switch(a.path());
        assert_eq!(
            win.live(),
            vec![c.path().to_path_buf(), a.path().to_path_buf()]
        );
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    }

    #[gpui::test]
    fn eviction_skips_a_view_with_a_running_job(cx: &mut TestAppContext) {
        let (a, b, c) = (repo("busy-a"), repo("busy-b"), repo("busy-c"));
        let mut win = open(&[&a, &b, &c], cx);
        win.session
            .update(&mut win.cx, |s, _| s.set_max_live_for_test(2));
        win.switch(b.path());
        let view_a = win.view(a.path()).expect("A is parked");
        view_a.update(&mut win.cx, |view, _| view.set_busy_for_test(true));
        win.switch(c.path());
        assert_eq!(
            win.live(),
            vec![a.path().to_path_buf(), c.path().to_path_buf()],
            "the busy A stays, the idle B goes"
        );
        // Nothing idle to drop: the cap is exceeded for a while.
        win.switch(b.path());
        let live = win.live();
        assert!(live.contains(&a.path().to_path_buf()));
        assert!(live.contains(&b.path().to_path_buf()));
    }

    #[gpui::test]
    fn eviction_keeps_a_view_with_a_commit_message_draft(cx: &mut TestAppContext) {
        let (a, b, c) = (repo("draft-a"), repo("draft-b"), repo("draft-c"));
        let mut win = open(&[&a, &b, &c], cx);
        win.session
            .update(&mut win.cx, |s, _| s.set_max_live_for_test(2));
        let view_a = win.active().expect("A is shown");
        // A blank message is no draft; typed text is.
        view_a.update(&mut win.cx, |view, cx| view.set_draft_for_test("  \n", cx));
        win.switch(b.path());
        view_a.update(&mut win.cx, |view, cx| {
            view.set_draft_for_test("wip: half a message", cx)
        });
        win.switch(c.path());
        assert_eq!(
            win.live(),
            vec![a.path().to_path_buf(), c.path().to_path_buf()],
            "A holds a draft and stays, the idle B goes"
        );
    }

    #[gpui::test]
    fn a_resumed_view_picks_up_a_commit_made_while_it_was_parked(cx: &mut TestAppContext) {
        let (a, b) = (repo("resume-a"), repo("resume-b"));
        let mut win = open(&[&a, &b], cx);
        let view_a = win.active().expect("A is shown");
        let history = view_a.read_with(&win.cx, |view, _| view.history());
        assert_eq!(history.read_with(&win.cx, |h, _| h.commit_count()), 2);

        win.switch(b.path());
        commit(a.path(), "c.txt", "three");
        win.switch(a.path());
        win.cx.run_until_parked();
        assert_eq!(
            history.read_with(&win.cx, |h, _| h.commit_count()),
            3,
            "the commit made in a terminal did not appear after the switch"
        );
    }

    #[gpui::test]
    fn a_project_never_touches_recent(cx: &mut TestAppContext) {
        let (a, b) = (repo("recent-a"), repo("recent-b"));
        let mut win = open(&[&a, &b], cx);
        win.switch(b.path());
        // A full reload of a parked view must not record it either.
        let view_a = win.view(a.path()).expect("A is parked");
        let history = view_a.read_with(&win.cx, |view, _| view.history());
        history.update(&mut win.cx, |history, cx| history.reload(cx));
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.recent(), 0);
    }

    #[gpui::test]
    fn a_lone_repository_still_goes_to_recent(cx: &mut TestAppContext) {
        let a = repo("lone-a");
        let id = test_support::seed_project(cx, "web", &[a.path().to_path_buf()]);
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        let path = a.path().to_path_buf();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_repository(path, window, cx)
            })
        });
        cx.run_until_parked();
        cx.run_until_parked();
        let recent = cx.update(|_, cx| cx.global::<crate::AppSettings>().settings.recent.len());
        assert_eq!(recent, 1);
        drop(id);
    }

    #[gpui::test]
    fn close_repository_in_a_project_returns_to_welcome(cx: &mut TestAppContext) {
        let (a, b) = (repo("close-a"), repo("close-b"));
        let mut win = open(&[&a, &b], cx);
        assert!(win.last_project().is_some());
        win.cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::workspace::CloseRepository), cx)
        });
        win.cx.run_until_parked();
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
        assert_eq!(win.last_project(), None);
    }

    #[gpui::test]
    fn repository_actions_reach_the_active_view(cx: &mut TestAppContext) {
        let (a, b) = (repo("act2-a"), repo("act2-b"));
        let mut win = open(&[&a, &b], cx);
        win.switch(b.path());
        let view_a = win.view(a.path()).expect("A is parked");
        let view_b = win.view(b.path()).expect("B is shown");
        assert!(view_b.read_with(&win.cx, |view, _| view.sidebar_open_for_test()));
        win.cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::repo_view::ToggleSidebar), cx)
        });
        win.cx.run_until_parked();
        assert!(!view_b.read_with(&win.cx, |view, _| view.sidebar_open_for_test()));
        assert!(view_a.read_with(&win.cx, |view, _| view.sidebar_open_for_test()));
    }

    #[gpui::test]
    fn a_switch_is_refused_while_a_dialog_is_open(cx: &mut TestAppContext) {
        let (a, b) = (repo("modal-a"), repo("modal-b"));
        let mut win = open(&[&a, &b], cx);
        win.cx.update(|window, cx| {
            win.workspace.update(cx, |workspace, cx| {
                workspace.open_repository_dialog(window, cx)
            })
        });
        win.cx.run_until_parked();
        assert!(
            win.cx
                .update(|window, cx| ui::overlay::layer_count(window, cx))
                > 0
        );
        win.switch(b.path());
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
        win.cx.update(ui::overlay::close_top);
        win.switch(b.path());
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    }

    #[gpui::test]
    fn a_switch_asked_from_inside_the_active_view_does_not_panic(cx: &mut TestAppContext) {
        let (a, b) = (repo("reent-a"), repo("reent-b"));
        let mut win = open(&[&a, &b], cx);
        let view_a = win.active().expect("A is shown");
        let weak = win.session.downgrade();
        let target = b.path().to_path_buf();
        win.cx.update(|window, cx| {
            view_a.update(cx, |_, cx| {
                ProjectSession::request_switch(&weak, target, window, cx);
            });
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    }

    #[gpui::test]
    fn retry_git_rebuilds_the_active_view(cx: &mut TestAppContext) {
        let (a, b) = (repo("retry-a"), repo("retry-b"));
        let mut win = open(&[&a, &b], cx);
        let before = win.active().expect("A is shown").entity_id();
        win.cx.update(|window, cx| {
            win.workspace
                .update(cx, |workspace, cx| workspace.retry_git(window, cx))
        });
        for _ in 0..4 {
            win.cx.run_until_parked();
        }
        let after = win.active().expect("A is shown again");
        assert_ne!(after.entity_id(), before, "the view was not rebuilt");
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    }

    #[gpui::test]
    fn opening_a_repository_of_the_project_switches_to_it(cx: &mut TestAppContext) {
        let (a, b) = (repo("route-a"), repo("route-b"));
        let mut win = open(&[&a, &b], cx);
        let path = b.path().to_path_buf();
        win.cx.update(|window, cx| {
            win.workspace.update(cx, |workspace, cx| {
                workspace.open_repository(path, window, cx)
            })
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.project_for_test().is_some()));
    }

    #[gpui::test]
    fn leaving_the_project_opens_the_repository_alone(cx: &mut TestAppContext) {
        let (a, b) = (repo("leave-a"), repo("leave-b"));
        let other = repo("leave-other");
        let mut win = open(&[&a, &b], cx);
        let path = other.path().to_path_buf();
        win.cx.update(|window, cx| {
            win.workspace.update(cx, |workspace, cx| {
                workspace.leave_project_and_open(path, window, cx)
            })
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.project_for_test().is_none()));
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.repository_for_test().is_some()));
        assert_eq!(win.last_project(), None);
        assert_eq!(win.recent(), 1);
    }

    #[gpui::test]
    fn removing_the_shown_repository_from_the_project_shows_another(cx: &mut TestAppContext) {
        let (a, b) = (repo("rm-a"), repo("rm-b"));
        let mut win = open(&[&a, &b], cx);
        let (id, path) = (win.id.clone(), a.path().to_path_buf());
        win.cx.update(|_, cx| {
            crate::update_settings(cx, |settings| {
                projects::remove_repo(&mut settings.projects, &id, &path).expect("removable");
            })
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert_eq!(win.live(), vec![b.path().to_path_buf()]);
    }

    #[gpui::test]
    fn removing_the_project_returns_to_welcome(cx: &mut TestAppContext) {
        let (a, b) = (repo("del-a"), repo("del-b"));
        let mut win = open(&[&a, &b], cx);
        let id = win.id.clone();
        win.cx.update(|_, cx| {
            crate::update_settings(cx, |settings| {
                projects::remove_project(&mut settings.projects, &id);
            })
        });
        win.cx.run_until_parked();
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
    }

    #[gpui::test]
    fn a_missing_folder_builds_no_view_and_can_be_removed(cx: &mut TestAppContext) {
        let b = repo("gone-b");
        let missing = std::env::temp_dir().join(format!("gitwarp-gone-{}", std::process::id()));
        let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
        assert!(win.live().is_empty(), "no view for a missing folder");
        assert!(win.active().is_none());
        assert!(win.cx.debug_bounds("project-remove-missing").is_some());

        win.session
            .update_in(&mut win.cx, |s, window, cx| s.remove_missing(window, cx));
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    }

    #[gpui::test]
    fn the_panel_lists_the_repositories_and_a_click_switches(cx: &mut TestAppContext) {
        let (a, b) = (repo("panel-a"), repo("panel-b"));
        let mut win = open(&[&a, &b], cx);
        assert!(win.cx.debug_bounds("project-panel").is_some());
        assert!(win.cx.debug_bounds("project-row-0").is_some());
        let second = win
            .cx
            .debug_bounds("project-row-1")
            .expect("the second row");
        win.cx
            .simulate_click(second.center(), gpui::Modifiers::default());
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    }
}
