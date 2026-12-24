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
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    div, point, px, size, App, AppContext, Bounds, Context, Entity, InteractiveElement,
    IntoElement, ParentElement, Point, Render, SharedString, Styled, Subscription, Task,
    WeakEntity, Window,
};

use git_core::{Error, FoundRepo, Git, Repo};
use ui::metrics::{FONT_UI, FS_BASE, FS_SM, STATUS};
use ui::theme::ActiveTheme;
use ui::{menu, toast, Button, IconName, ToastKind};

use crate::add_repo_dialog::{self, AddFn, AddRepoDialog};
use crate::format::{display_path, home_dir};
use crate::network_service::JobOrigin;
use crate::open_dialog::{pick_folder, Browse};
use crate::rescan::{self, AddManyFn, NewFoundDialog, Scanned};
use crate::welcome::{locate_outcome, LocateOutcome};
use crate::welcome_projects::{self, RenameDialog};

use crate::project_bulk::{self, BulkKind, Finish, Prepared, ProjectBulk, RepoOutcome};
use crate::project_overview::{
    OpenFileFn, OpenHistoryFn, OverviewData, OverviewRepo, ProjectOverview,
};
use crate::project_panel::{
    self, project_window_title, strip_title, BulkFn, CallbackFn, FoundBanner, MenuFn, OverviewFn,
    PanelRow, ProjectAction, ProjectActionFn, ProjectChrome, RepoActionFn, RepoCommand, RepoMenuFn,
    SwitchFn, TabsState,
};
use crate::project_status::{ProjectStatus, RepoStatus};
use crate::projects::{self, HideTab, ProjectLayout, ProjectRecord, Relocated, RemoveRepoError};
use crate::repo_view::RepositoryView;
use crate::workspace::{
    git_label, git_tooltip, inline_window_controls, repo_name, title_strip, titlebar_end,
    titlebar_fill, uses_title_strip, window_titlebar, Workspace,
};

/// The most repositories of a project that stay built at once.
pub(crate) const MAX_LIVE_VIEWS: usize = 8;

/// How long after a Changes or History reload the shown repository's status
/// is read again (a burst of reloads costs one read).
const REFRESH_DEBOUNCE: Duration = Duration::from_secs(1);

/// What to show once a repository is the shown one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenTarget {
    /// The repository's History.
    History,
    /// Its Changes view with this file (relative to the repository) selected.
    File(String),
}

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

/// The manual rescan's toast: what was found, and the early stop when the scan
/// gave up on a very large folder (the same note as the New project dialog).
fn rescan_toast_text(found: &str, truncated: bool) -> String {
    if truncated {
        format!("{found} {}", ui::t!("projects.new.truncated"))
    } else {
        found.to_owned()
    }
}

/// The layout setting now.
fn current_layout(cx: &App) -> ProjectLayout {
    cx.try_global::<crate::AppSettings>()
        .map(|state| state.settings.project_layout)
        .unwrap_or_default()
}

/// A built repository view and when it was shown last.
struct LiveView {
    path: PathBuf,
    view: Entity<RepositoryView>,
    /// From the session's counter: bigger is more recent.
    last_used: u64,
    /// The view's reload counter as last seen, to tell a Changes or History
    /// reload from any other redraw.
    seen_reloads: u64,
    _observer: Subscription,
}

pub(crate) struct ProjectSession {
    /// A copy of the stored record, replaced when the settings change.
    record: ProjectRecord,
    views: Vec<LiveView>,
    active: Active,
    panel_collapsed: bool,
    /// The layout setting as last seen, to notice a live change.
    layout: ProjectLayout,
    /// Scroll and measurements of the tab strip, kept across snapshots.
    tabs: TabsState,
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
    /// Branch, changes and ahead/behind of every repository.
    status: Entity<ProjectStatus>,
    overview: Entity<ProjectOverview>,
    /// The Overview takes the centre instead of the shown repository.
    overview_active: bool,
    /// Something to show as soon as that repository is the shown one.
    pending_open: Option<(PathBuf, OpenTarget)>,
    /// The debounced status reads, one per repository.
    refresh_tasks: HashMap<PathBuf, Task<()>>,
    /// Fetch / Pull / Push over the repositories: the run and its results.
    bulk: ProjectBulk,
    /// Repositories whose last bulk run failed, with the job and the reason
    /// (their panel glyph); gone with the session.
    failures: HashMap<PathBuf, (BulkKind, String)>,
    /// What the last rescan found that is neither in the project nor
    /// dismissed: the banner's repositories.
    found: Vec<FoundRepo>,
    /// Bumped per rescan, so only the newest answer is applied.
    rescan_generation: u64,
    add_dialog: Option<Entity<AddRepoDialog>>,
    found_dialog: Option<Entity<NewFoundDialog>>,
    rename_dialog: Option<Entity<RenameDialog>>,
    /// A chrome flush is queued for the end of this effect cycle.
    chrome_dirty: bool,
    /// The chrome of the last flush, for the missing-folder screen's renders.
    chrome_cache: Option<ProjectChrome>,
    /// How many times the shown view was handed the chrome.
    #[cfg(test)]
    flushes: usize,
    _status: Subscription,
    _activation: Subscription,
    _settings: Subscription,
}

/// See [`ProjectSession::menu_state`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectMenuState {
    pub has_folder: bool,
    pub bulk_busy: bool,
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
        let status = cx.new(|_| ProjectStatus::new(git.as_ref().ok().cloned()));
        let overview = cx.new(|cx| ProjectOverview::new(status.clone(), cx));
        let status_observer = cx.observe(&status, |this, _, cx| {
            this.push_chrome(cx);
            cx.notify();
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.refresh_on_activation(cx);
            }
        });
        let this = Self {
            record,
            views: Vec::new(),
            active: Active::Pending,
            panel_collapsed: false,
            layout: current_layout(cx),
            tabs: TabsState::default(),
            max_live: MAX_LIVE_VIEWS,
            generation: 0,
            tick: 0,
            probes: HashMap::new(),
            git,
            workspace,
            repo_bounds: Rc::new(Cell::new(None)),
            status,
            overview,
            overview_active: false,
            pending_open: None,
            refresh_tasks: HashMap::new(),
            bulk: ProjectBulk::default(),
            failures: HashMap::new(),
            found: Vec::new(),
            rescan_generation: 0,
            add_dialog: None,
            found_dialog: None,
            rename_dialog: None,
            chrome_dirty: false,
            chrome_cache: None,
            #[cfg(test)]
            flushes: 0,
            _status: status_observer,
            _activation: activation,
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
                this.refresh_status(this.repo_paths(), cx);
                match target {
                    Some(target) => this.activate(target, window, cx),
                    None => cx.notify(),
                }
                // Once per session, silently: a banner says what is new.
                this.rescan(false, window, cx);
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

    fn repo_paths(&self) -> Vec<PathBuf> {
        self.record
            .repos
            .iter()
            .map(|repo| repo.path.clone())
            .collect()
    }

    /// Reads these repositories' statuses again (in the background).
    fn refresh_status(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.status
            .update(cx, |status, cx| status.refresh(paths, cx));
    }

    /// Window activation: every repository again, at most every 30 seconds.
    fn refresh_on_activation(&mut self, cx: &mut Context<Self>) {
        let paths = self.repo_paths();
        let now = Instant::now();
        self.status
            .update(cx, |status, cx| status.refresh_throttled(paths, now, cx));
    }

    /// A built view redrew. When it is the shown one and its Changes or
    /// History reloaded since the last look, its status is read again after a
    /// pause (a redraw alone never starts a read: reading answers by redrawing).
    fn view_notified(&mut self, view: Entity<RepositoryView>, cx: &mut Context<Self>) {
        let reloads = view.read(cx).reload_count();
        let Some(live) = self
            .views
            .iter_mut()
            .find(|live| live.view.entity_id() == view.entity_id())
        else {
            return;
        };
        if live.seen_reloads == reloads {
            return;
        }
        live.seen_reloads = reloads;
        let path = live.path.clone();
        if !matches!(&self.active, Active::Repo(current) if *current == path) {
            return;
        }
        let read = path.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH_DEBOUNCE).await;
            this.update(cx, |this, cx| this.refresh_status(vec![read], cx))
                .ok();
        });
        self.refresh_tasks.insert(path, task);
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
        self.pending_open = None;
        // Picking a repository leaves the Overview, also the one on show.
        if self.overview_active {
            self.overview_active = false;
            self.push_chrome(cx);
            cx.notify();
        }
        if matches!(&self.active, Active::Repo(current) if *current == path) {
            return;
        }
        self.begin_switch(path, window, cx);
    }

    /// Asks to show `target` of the repository at `path` (deferred, like
    /// [`Self::request_switch`]): a double click on an Overview row, a click on
    /// a changed file.
    pub(crate) fn request_open(
        session: &WeakEntity<Self>,
        path: PathBuf,
        target: OpenTarget,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = session.clone();
        window.defer(cx, move |window, cx| {
            session
                .update(cx, |session, cx| {
                    session.open_requested(path, target, window, cx)
                })
                .ok();
        });
    }

    fn open_requested(
        &mut self,
        path: PathBuf,
        target: OpenTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ui::overlay::layer_count(window, cx) > 0 || !self.has_repo(&path) {
            return;
        }
        self.overview_active = false;
        self.pending_open = Some((path.clone(), target));
        if matches!(&self.active, Active::Repo(current) if *current == path) {
            self.push_chrome(cx);
            self.apply_pending_open(&path, window, cx);
            cx.notify();
        } else {
            self.begin_switch(path, window, cx);
        }
    }

    /// Shows what [`Self::request_open`] asked for, when `path` is the shown
    /// repository.
    fn apply_pending_open(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, target)) = self.pending_open.take_if(|(pending, _)| pending == path) else {
            return;
        };
        let Some(view) = self.live(path).map(|live| live.view.clone()) else {
            return;
        };
        view.update(cx, |view, cx| match target {
            OpenTarget::History => view.show_history(window, cx),
            OpenTarget::File(file) => {
                view.show_changes(window, cx);
                view.select_changed_path(&file, cx);
            }
        });
    }

    /// The id of the open project.
    pub(crate) fn project_id(&self) -> &str {
        &self.record.id
    }

    /// What the Project menu greys its items by: whether the project has a
    /// folder to rescan and whether a bulk run is going.
    pub(crate) fn menu_state(&self) -> ProjectMenuState {
        ProjectMenuState {
            has_folder: self.record.folder.is_some(),
            bulk_busy: self.bulk.view().busy(),
        }
    }

    /// Asks to show (`true`) or leave (`false`) the Overview. Deferred: the
    /// request comes from inside the shown view's handlers.
    pub(crate) fn request_overview(
        session: &WeakEntity<Self>,
        active: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = session.clone();
        window.defer(cx, move |_, cx| {
            session
                .update(cx, |session, cx| session.set_overview(active, cx))
                .ok();
        });
    }

    fn set_overview(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.overview_active == active {
            return;
        }
        self.overview_active = active;
        self.push_chrome(cx);
        cx.notify();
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
                let old = old.clone();
                if let Some(live) = self.live(&old) {
                    let view = live.view.clone();
                    view.update(cx, |view, cx| view.park(window, cx));
                }
                // What was done in the repository while it was shown.
                self.refresh_status(vec![old], cx);
            }
        }
        let missing = self.probes.get(&path).is_some_and(|probe| probe.missing);
        if missing {
            // The folder vanished while the view was parked.
            self.views.retain(|live| live.path != path);
            self.active = Active::Missing(path.clone());
            self.flush_chrome(cx);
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
                    let observer = cx.observe(&view, |this, view, cx| this.view_notified(view, cx));
                    self.views.push(LiveView {
                        path: path.clone(),
                        view: view.clone(),
                        last_used: tick,
                        seen_reloads: view.read(cx).reload_count(),
                        _observer: observer,
                    });
                    view
                }
            };
            self.active = Active::Repo(path.clone());
            // The view gets the current chrome before it is shown.
            self.flush_chrome(cx);
            // A job of a bulk run (or a cancelled one still stopping) works in
            // this repository: the view must not start a second git process.
            let held = self.bulk.holds(&path);
            view.update(cx, |view, cx| {
                view.set_bulk_running(held, cx);
                view.resume(window, cx);
            });
            self.apply_pending_open(&path, window, cx);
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
        let bulk = self.bulk.view();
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
                let status = self.status.read(cx).status(&repo.path);
                PanelRow {
                    path: repo.path.clone(),
                    name: repo_name(&repo.path),
                    branch: branch.map(SharedString::from),
                    missing: probe.is_some_and(|probe| probe.missing)
                        || matches!(status, Some(RepoStatus::Missing)),
                    hidden: self.record.hidden_tabs.contains(&repo.path),
                    summary: status.and_then(RepoStatus::summary),
                    running: bulk.is_running(&repo.path),
                    failed: self
                        .failures
                        .get(&repo.path)
                        .map(|(kind, msg)| kind.last_failed(msg)),
                }
            })
            .collect();
        let weak = cx.weak_entity();
        let switch_weak = weak.clone();
        let switch: SwitchFn = Rc::new(move |path, window, cx| {
            ProjectSession::request_switch(&switch_weak, path, window, cx);
        });
        let toggle_collapsed: CallbackFn = Rc::new({
            let weak = weak.clone();
            move |_, cx| {
                weak.update(cx, |session, cx| session.toggle_collapsed(cx))
                    .ok();
            }
        });
        let ok_weak = weak.clone();
        let network_ok: SwitchFn = Rc::new(move |path, window, cx| {
            let session = ok_weak.clone();
            window.defer(cx, move |_, cx| {
                session
                    .update(cx, |session, cx| session.clear_failure(&path, cx))
                    .ok();
            });
        });
        let hide_weak = weak.clone();
        let hide_tab: SwitchFn = Rc::new(move |path, window, cx| {
            hide_weak
                .update(cx, |session, cx| session.hide_tab(path, window, cx))
                .ok();
        });
        let show_weak = weak.clone();
        let show_tab: SwitchFn = Rc::new(move |path, window, cx| {
            show_weak
                .update(cx, |session, cx| session.show_tab(path, window, cx))
                .ok();
        });
        let project_weak = weak.clone();
        let project_menu: MenuFn = Rc::new(move |anchor, window, cx| {
            project_weak
                .update(cx, |session, cx| {
                    session.open_project_menu(anchor, true, window, cx)
                })
                .ok();
        });
        let actions_weak = weak.clone();
        let actions_menu: MenuFn = Rc::new(move |anchor, window, cx| {
            actions_weak
                .update(cx, |session, cx| {
                    session.open_project_menu(anchor, false, window, cx)
                })
                .ok();
        });
        let overview_weak = weak.clone();
        let set_overview: OverviewFn = Rc::new(move |active, window, cx| {
            ProjectSession::request_overview(&overview_weak, active, window, cx);
        });
        let overflow_weak = weak.clone();
        let overflow_menu: MenuFn = Rc::new(move |anchor, window, cx| {
            overflow_weak
                .update(cx, |session, cx| {
                    session.open_overflow_menu(anchor, window, cx)
                })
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
            layout: self.layout,
            tabs: self.tabs.clone(),
            hide_tab,
            show_tab,
            network_ok,
            project_menu,
            actions_menu,
            project_action: self.project_action_fn(cx),
            found: self.found_banner(),
            overflow_menu,
            overview_active: self.overview_active,
            overview: self.overview.clone(),
            set_overview,
            bulk,
            run_bulk: self.run_bulk_fn(cx),
            cancel_bulk: Rc::new({
                let weak = weak.clone();
                move |window, cx| ProjectSession::request_cancel_bulk(&weak, window, cx)
            }),
            repo_menu: self.repo_menu_fn(cx),
        }
    }

    /// Starts a bulk run (deferred: the Overview calls it from its own update).
    fn run_bulk_fn(&self, cx: &mut Context<Self>) -> BulkFn {
        let weak = cx.weak_entity();
        Rc::new(move |kind, ids, window, cx| {
            ProjectSession::request_bulk(&weak, kind, ids, window, cx);
        })
    }

    /// Opens the Fetch / Pull / Push menu of a repository at the pointer.
    fn repo_menu_fn(&self, cx: &mut Context<Self>) -> RepoMenuFn {
        let weak = cx.weak_entity();
        Rc::new(move |path, position, window, cx| {
            weak.update(cx, |session, cx| {
                session.open_repo_menu(path, position, window, cx)
            })
            .ok();
        })
    }

    /// What the Overview lists, with the callbacks that act on the session.
    fn overview_data(&self, cx: &mut Context<Self>) -> OverviewData {
        let weak = cx.weak_entity();
        let history_weak = weak.clone();
        let open_history: OpenHistoryFn = Rc::new(move |path, window, cx| {
            ProjectSession::request_open(&history_weak, path, OpenTarget::History, window, cx);
        });
        let open_file: OpenFileFn = Rc::new({
            let weak = weak.clone();
            move |path, file, window, cx| {
                ProjectSession::request_open(&weak, path, OpenTarget::File(file), window, cx);
            }
        });
        let home = crate::format::home_dir();
        let place = match projects::project_where(&self.record, home.as_deref()) {
            projects::ProjectWhere::Folder(folder) => folder.into(),
            projects::ProjectWhere::Locations(n) => {
                ui::i18n::t_count("projects.welcome.locations", n as u64, &[])
            }
        };
        OverviewData {
            name: self.record.name.clone().into(),
            place,
            repos: self
                .record
                .repos
                .iter()
                .map(|repo| OverviewRepo {
                    path: repo.path.clone(),
                    name: repo_name(&repo.path),
                })
                .collect(),
            open_history,
            open_file,
            bulk: self.bulk.view(),
            run_bulk: self.run_bulk_fn(cx),
            repo_menu: self.repo_menu_fn(cx),
            found: (self.layout == ProjectLayout::Tabs)
                .then(|| self.found_banner())
                .flatten(),
            project_action: self.project_action_fn(cx),
        }
    }

    /// Asks for the project snapshot to reach the shown view: coalesced, so
    /// any number of requests in one effect cycle build it once.
    fn push_chrome(&mut self, cx: &mut Context<Self>) {
        if self.chrome_dirty {
            return;
        }
        self.chrome_dirty = true;
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.flush_chrome(cx)).ok();
        });
    }

    /// Builds the snapshot and hands it to the shown view (a parked view gets
    /// it when it is shown, in [`Self::activate`]).
    fn flush_chrome(&mut self, cx: &mut Context<Self>) {
        self.chrome_dirty = false;
        // The tab of the shown repository scrolls into view once the strip
        // lays out.
        if let Some(path) = self.current_path() {
            let visible = self
                .record
                .repos
                .iter()
                .filter(|repo| !self.record.hidden_tabs.contains(&repo.path));
            if let Some(index) = visible.into_iter().position(|repo| repo.path == path) {
                self.tabs.scroll.scroll_to_item(index);
            }
        }
        let chrome = self.chrome(cx);
        let data = self.overview_data(cx);
        self.overview
            .update(cx, |overview, cx| overview.set_data(data, cx));
        self.chrome_cache = Some(chrome.clone());
        if let Some(view) = self.active_view() {
            #[cfg(test)]
            {
                self.flushes += 1;
            }
            view.update(cx, |view, cx| view.set_project(Some(chrome), cx));
        } else {
            cx.notify();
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
        // The layout setting and the hidden tabs change what is drawn, not
        // which views exist: no view is rebuilt for them.
        let layout = current_layout(cx);
        let layout_changed = layout != self.layout;
        self.layout = layout;
        let tabs_changed = stored.hidden_tabs != self.record.hidden_tabs;
        if stored == self.record {
            if layout_changed {
                self.push_chrome(cx);
                cx.notify();
            }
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
            if layout_changed || tabs_changed {
                self.push_chrome(cx);
                cx.notify();
            }
            return;
        }
        let active_removed = self
            .current_path()
            .is_some_and(|current| removed.iter().any(|path| path == current));
        self.views.retain(|live| !removed.contains(&live.path));
        for path in &removed {
            self.probes.remove(path);
        }
        self.status.update(cx, |status, _| status.forget(&removed));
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
                let mut found = Vec::new();
                for (path, probe) in probes {
                    if this.has_repo(&path) {
                        this.probes.insert(path.clone(), probe);
                        found.push(path);
                    }
                }
                this.refresh_status(found, cx);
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
        let handle = self.git.as_ref().ok().cloned();
        self.status.update(cx, |status, _| status.set_git(handle));
        self.refresh_status(self.repo_paths(), cx);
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

    /// Hides the tab of `path` (the repository stays in the project). The
    /// settings change redraws the strip; no view is rebuilt.
    fn hide_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let mut outcome = None;
        crate::update_settings(cx, |settings| {
            outcome = Some(projects::hide_tab(&mut settings.projects, &id, &path));
        });
        match outcome {
            Some(HideTab::Hidden) => {
                toast::show(
                    ToastKind::Info,
                    ui::t!("projects.tabs.hidden_toast", name = repo_name(&path)),
                    window,
                    cx,
                );
            }
            Some(HideTab::LastVisible) => {
                toast::show(
                    ToastKind::Info,
                    ui::t!("projects.tabs.last_visible"),
                    window,
                    cx,
                );
            }
            Some(HideTab::Ignored) | None => {}
        }
    }

    /// Shows the tab of `path` again and opens the repository.
    fn show_tab(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let shown = path.clone();
        crate::update_settings(cx, |settings| {
            projects::show_tab(&mut settings.projects, &id, &shown);
        });
        Self::request_switch(&cx.weak_entity(), path, window, cx);
    }

    /// Ctrl+Tab (`forward`) / Ctrl+Shift+Tab: the next repository of the
    /// project. The tab strip skips hidden tabs; the panel lists everything.
    pub(crate) fn cycle(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        // The Overview is not a repository to cycle through.
        if self.overview_active {
            return;
        }
        let Some(current) = self.current_path() else {
            return;
        };
        let hidden: &[PathBuf] = match self.layout {
            ProjectLayout::Tabs => &self.record.hidden_tabs,
            ProjectLayout::Panel => &[],
        };
        let Some(next) = projects::next_repo(&self.record.repos, hidden, current, forward) else {
            return;
        };
        if next != current {
            Self::request_switch(&cx.weak_entity(), next, window, cx);
        }
    }

    /* ------------------------------ bulk operations ------------------------------ */

    /// Asks to run `kind` over `ids` (`None`: every repository whose folder
    /// exists). Deferred: the Overview asks from inside its own update.
    pub(crate) fn request_bulk(
        session: &WeakEntity<Self>,
        kind: BulkKind,
        ids: Option<Vec<PathBuf>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = session.clone();
        window.defer(cx, move |window, cx| {
            session
                .update(cx, |session, cx| session.start_bulk(kind, ids, window, cx))
                .ok();
        });
    }

    /// Asks to stop the run in progress (deferred, like the other requests).
    fn request_cancel_bulk(session: &WeakEntity<Self>, window: &mut Window, cx: &mut App) {
        let session = session.clone();
        window.defer(cx, move |window, cx| {
            session
                .update(cx, |session, cx| session.cancel_bulk(window, cx))
                .ok();
        });
    }

    /// A context menu item on one repository (deferred).
    fn request_repo_command(
        session: &WeakEntity<Self>,
        command: RepoCommand,
        path: PathBuf,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = session.clone();
        window.defer(cx, move |window, cx| {
            session
                .update(cx, |session, cx| {
                    session.repo_command(command, path, window, cx)
                })
                .ok();
        });
    }

    /// Whether the folder of `path` is gone, as far as is known.
    fn repo_is_missing(&self, path: &Path, cx: &App) -> bool {
        self.probes.get(path).is_some_and(|probe| probe.missing)
            || matches!(self.status.read(cx).status(path), Some(RepoStatus::Missing))
    }

    /// The context menu of a repository: the full one, or Locate… and Remove
    /// from project for a missing folder.
    fn open_repo_menu(
        &mut self,
        path: PathBuf,
        position: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let missing = self.repo_is_missing(&path, cx);
        let weak = cx.weak_entity();
        let run: RepoActionFn = Rc::new(move |command, path, window, cx| {
            ProjectSession::request_repo_command(&weak, command, path, window, cx);
        });
        let entries = project_panel::repo_menu_entries(&path, missing, self.bulk.is_busy(), run);
        menu::open_context_menu(position, entries, window, cx);
    }

    /// Runs a context menu command on the repository at `path`.
    fn repo_command(
        &mut self,
        command: RepoCommand,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.has_repo(&path) {
            return;
        }
        match command {
            RepoCommand::Bulk(kind) => self.repo_action(kind, path, window, cx),
            RepoCommand::OpenWindow => {
                self.workspace
                    .update(cx, |workspace, cx| {
                        workspace.open_repository_window(path, window, cx)
                    })
                    .ok();
            }
            RepoCommand::Reveal => {
                cx.reveal_path(&path);
                toast::show(
                    ToastKind::Info,
                    ui::t!(
                        "projects.repo.revealed",
                        path = display_path(&path, home_dir().as_deref())
                    ),
                    window,
                    cx,
                );
            }
            RepoCommand::CopyPath => crate::copy_with_toast(
                path.display().to_string(),
                ui::t!("welcome.recent.toast.path_copied"),
                window,
                cx,
            ),
            RepoCommand::Remove => self.remove_repo(path, window, cx),
            RepoCommand::Locate => self.locate(path, window, cx),
        }
    }

    /// Fetch, Pull or Push of one repository. The shown repository does it
    /// through its own toolbar action (with the full prompts and results);
    /// any other goes through a run of one.
    fn repo_action(
        &mut self,
        kind: BulkKind,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = matches!(&self.active, Active::Repo(active) if *active == path);
        if let (true, Some(view)) = (shown, self.active_view()) {
            view.update(cx, |view, cx| match kind {
                BulkKind::Fetch => view.fetch_remotes(window, cx),
                BulkKind::Pull => view.pull_branch(window, cx),
                BulkKind::Push => view.push_branch(window, cx),
            });
            return;
        }
        self.start_bulk(kind, Some(vec![path]), window, cx);
    }

    /// Starts a run over `ids` (`None`: every repository with a folder). Does
    /// nothing while a run goes.
    fn start_bulk(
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
    fn pump_bulk(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(path) = self.bulk.next_start() {
            self.bulk_start_repo(path, generation, window, cx);
        }
        self.push_chrome(cx);
        cx.notify();
    }

    /// Works on one repository: reads it, decides whether anything is to be
    /// done, runs the job on the background executor and records the outcome.
    /// Its live view is marked busy meanwhile, so the watcher holds its flush.
    fn bulk_start_repo(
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

    /// A repository's job ended: records it, refreshes what it changed and
    /// either starts the next repositories or, with the last one, tells the
    /// user how the run went.
    /// A later job on `path` succeeded: its failed glyph goes.
    fn clear_failure(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.failures.remove(path).is_some() {
            self.push_chrome(cx);
            cx.notify();
        }
    }

    fn bulk_repo_done(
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
    fn show_bulk_result(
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
    fn cancel_bulk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn open_bulk_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// The project menu under `anchor`: the chip's (`top`, with Fetch all and
    /// Pull all) or the panel header's.
    fn open_project_menu(
        &mut self,
        anchor: Bounds<gpui::Pixels>,
        top: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chrome = self.chrome(cx);
        let entries = project_panel::project_entries(&chrome, top, cx);
        menu::open_dropdown(anchor, entries, window, cx);
    }

    /// The overflow button's list of all repositories.
    fn open_overflow_menu(
        &mut self,
        anchor: Bounds<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chrome = self.chrome(cx);
        let branch = self.current_branch(cx);
        let entries = project_panel::overflow_entries(&chrome, branch);
        menu::open_dropdown(anchor, entries, window, cx);
    }

    /// The shown repository's branch, when its view knows it.
    fn current_branch(&self, cx: &App) -> Option<SharedString> {
        self.active_view()
            .and_then(|view| view.read(cx).current_branch(cx))
            .map(SharedString::from)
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

    /// "Remove from project" of the missing-folder state.
    fn remove_missing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Active::Missing(path) = &self.active else {
            return;
        };
        let path = path.clone();
        self.remove_repo(path, window, cx);
    }

    /// Removes a repository from the project (the folder on disk is not
    /// touched). The last one is refused. When it was the shown one, the
    /// settings change makes the session show the next repository.
    fn remove_repo(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let mut outcome = None;
        crate::update_settings(cx, |settings| {
            outcome = Some(projects::remove_repo(&mut settings.projects, &id, &path));
        });
        match outcome {
            Some(Err(RemoveRepoError::LastRepo)) => {
                toast::show(
                    ToastKind::Warn,
                    ui::t!("projects.toast.last_repo"),
                    window,
                    cx,
                );
            }
            Some(Ok(())) => {
                toast::show(
                    ToastKind::Info,
                    ui::t!(
                        "projects.repo.removed",
                        name = repo_name(&path),
                        project = self.record.name.clone()
                    ),
                    window,
                    cx,
                );
            }
            _ => {}
        }
    }

    /* ----------------------- project management ----------------------- */

    /// The callback behind the project menu and the rescan banner.
    fn project_action_fn(&self, cx: &mut Context<Self>) -> ProjectActionFn {
        let weak = cx.weak_entity();
        Rc::new(move |action, window, cx| {
            ProjectSession::request_action(&weak, action, window, cx);
        })
    }

    /// Runs a project action (deferred: the menus and the banner call it from
    /// inside handlers of the shown view).
    pub(crate) fn request_action(
        session: &WeakEntity<Self>,
        action: ProjectAction,
        window: &mut Window,
        cx: &mut App,
    ) {
        let session = session.clone();
        window.defer(cx, move |window, cx| {
            session
                .update(cx, |session, cx| session.run_action(action, window, cx))
                .ok();
        });
    }

    fn run_action(&mut self, action: ProjectAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            ProjectAction::AddRepo => self.open_add_dialog(window, cx),
            ProjectAction::Rescan => self.rescan(true, window, cx),
            ProjectAction::Rename => self.open_rename_dialog(window, cx),
            ProjectAction::Close => self.project_deleted(window, cx),
            ProjectAction::RemoveProject => self.confirm_remove_project(window, cx),
            ProjectAction::AddFound => self.open_found_dialog(window, cx),
            ProjectAction::DismissFound => self.dismiss_found(cx),
        }
    }

    /// The banner's data while a rescan's finds wait.
    fn found_banner(&self) -> Option<FoundBanner> {
        let folder = self.record.folder.as_deref()?;
        (!self.found.is_empty()).then(|| FoundBanner {
            count: self.found.len(),
            folder: display_path(folder, home_dir().as_deref()).into(),
        })
    }

    /// Rename project…: the Welcome screen's dialog. The settings change
    /// renames the window.
    fn open_rename_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .rename_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.read(cx).layer_gone(window, cx))
        {
            return;
        }
        let after: Rc<dyn Fn(&mut App)> = Rc::new(|_| {});
        self.rename_dialog = Some(welcome_projects::open_rename(
            self.record.id.clone(),
            self.record.name.clone(),
            after,
            window,
            cx,
        ));
    }

    /// Remove project…: asks, deletes the record and goes back to Welcome.
    fn confirm_remove_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        welcome_projects::confirm_remove_project(
            self.record.id.clone(),
            self.record.name.clone(),
            move |window, cx| {
                workspace
                    .update(cx, |workspace, cx| workspace.show_welcome(window, cx))
                    .ok();
            },
            window,
            cx,
        );
    }

    /// Add repository…: the dialog; the repository is added when it is confirmed.
    fn open_add_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .add_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.read(cx).layer_gone(window, cx))
        {
            return;
        }
        let weak = cx.weak_entity();
        let on_add: AddFn = Rc::new(move |path, window, cx| {
            weak.update(cx, |session, cx| session.add_repos(vec![path], window, cx))
                .ok();
        });
        self.add_dialog = Some(add_repo_dialog::open(
            self.record.id.clone(),
            self.record.name.clone().into(),
            on_add,
            window,
            cx,
        ));
    }

    /// Adds repositories to the project (in the order given, after the
    /// existing ones). Nothing is switched: the new rows get their status read.
    fn add_repos(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let mut added = 0;
        let list = paths.clone();
        crate::update_settings(cx, |settings| {
            added = projects::add_repos(&mut settings.projects, &id, &list);
        });
        self.found.retain(|found| !paths.contains(&found.path));
        self.push_chrome(cx);
        cx.notify();
        let project = self.record.name.clone();
        let text = match (paths.as_slice(), added) {
            (_, 0) => return,
            ([only], _) => ui::t!(
                "projects.add.toast",
                name = repo_name(only),
                project = project
            ),
            _ => ui::i18n::t_count(
                "projects.found.added",
                added as u64,
                &[("project", &project)],
            ),
        };
        toast::show(ToastKind::Ok, text, window, cx);
    }

    /// Rescan folder: looks below the project's folder (off the UI thread) for
    /// repositories that are not in the project and not dismissed. `manual`
    /// says so with toasts; the silent run on open only shows the banner.
    fn rescan(&mut self, manual: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.record.folder.clone() else {
            return;
        };
        if manual {
            toast::show(
                ToastKind::Info,
                ui::t!(
                    "projects.rescan.scanning",
                    folder = display_path(&folder, home_dir().as_deref())
                ),
                window,
                cx,
            );
        }
        self.rescan_generation += 1;
        let generation = self.rescan_generation;
        cx.spawn_in(window, async move |this, cx| {
            let scanned = cx
                .background_executor()
                .spawn(async move { rescan::scan(&folder) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_rescan(generation, scanned, manual, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_rescan(
        &mut self,
        generation: u64,
        scanned: Scanned,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another rescan was asked for meanwhile.
        if generation != self.rescan_generation {
            return;
        }
        let (repos, truncated) = match scanned {
            Scanned::Repos { repos, truncated } => (repos, truncated),
            Scanned::Missing => {
                if manual {
                    toast::show(
                        ToastKind::Warn,
                        ui::t!("projects.add.error_missing"),
                        window,
                        cx,
                    );
                }
                return;
            }
        };
        let paths: Vec<PathBuf> = repos.iter().map(|repo| repo.path.clone()).collect();
        let new = projects::rescan_diff(&paths, &self.record.repos, &self.record.dismissed_found);
        self.found = repos
            .into_iter()
            .filter(|repo| new.contains(&repo.path))
            .collect();
        if manual {
            let text = if self.found.is_empty() {
                ui::t!("projects.rescan.none")
            } else {
                ui::i18n::t_count("projects.rescan.found", self.found.len() as u64, &[])
            };
            let text = rescan_toast_text(&text, truncated);
            let kind = if truncated {
                ToastKind::Warn
            } else {
                ToastKind::Info
            };
            toast::show(kind, text, window, cx);
        }
        self.push_chrome(cx);
        cx.notify();
    }

    /// The banner's Add: the dialog listing the new repositories, all ticked.
    fn open_found_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.record.folder.clone() else {
            return;
        };
        if self.found.is_empty()
            || self
                .found_dialog
                .as_ref()
                .is_some_and(|dialog| !dialog.read(cx).layer_gone(window, cx))
        {
            return;
        }
        let weak = cx.weak_entity();
        let on_add: AddManyFn = Rc::new(move |paths, window, cx| {
            weak.update(cx, |session, cx| session.add_repos(paths, window, cx))
                .ok();
        });
        let label = display_path(&folder, home_dir().as_deref()).into();
        self.found_dialog = Some(rescan::open(
            &folder,
            label,
            &self.found,
            on_add,
            window,
            cx,
        ));
    }

    /// The banner's Dismiss: these repositories stay out of the banner until
    /// they are added by hand.
    fn dismiss_found(&mut self, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let paths: Vec<PathBuf> = self.found.drain(..).map(|repo| repo.path).collect();
        crate::update_settings(cx, |settings| {
            projects::dismiss_found(&mut settings.projects, &id, &paths);
        });
        self.push_chrome(cx);
        cx.notify();
    }

    /// Locate… on a missing repository: pick its new folder, which must be a
    /// repository root and not a linked worktree.
    fn locate(&mut self, old: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(cx);
        let git = self.git.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = match picked.await {
                Browse::Picked(Some(path)) => path,
                Browse::Picked(None) | Browse::Cancelled => return,
                Browse::Failed(message) => {
                    this.update_in(cx, |_, window, cx| {
                        crate::new_project_dialog::picker_failed(message, window, cx)
                    })
                    .ok();
                    return;
                }
            };
            let outcome = cx
                .background_executor()
                .spawn({
                    let picked = picked.clone();
                    async move {
                        match git {
                            Ok(git) => {
                                let opened =
                                    Repo::open(git, &picked).map(|repo| repo.root().to_path_buf());
                                locate_outcome(&picked, opened, git_core::is_linked_worktree)
                            }
                            Err(error) => LocateOutcome::Failed(error.to_string()),
                        }
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_locate(old, picked, outcome, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The end of [`Self::locate`]: a repository root replaces the entry (the
    /// settings change turns the missing state into a live view), anything
    /// else is an error toast.
    fn finish_locate(
        &mut self,
        old: PathBuf,
        picked: PathBuf,
        outcome: LocateOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = home_dir();
        let root = match outcome {
            LocateOutcome::Repository(root) => root,
            LocateOutcome::NotRepository => {
                toast::show(
                    ToastKind::Error,
                    ui::t!(
                        "welcome.recent.toast.locate_not_repo",
                        path = display_path(&picked, home.as_deref())
                    ),
                    window,
                    cx,
                );
                return;
            }
            LocateOutcome::LinkedWorktree => {
                toast::show(
                    ToastKind::Error,
                    ui::t!(
                        "welcome.recent.toast.locate_worktree",
                        path = display_path(&picked, home.as_deref())
                    ),
                    window,
                    cx,
                );
                return;
            }
            LocateOutcome::Failed(error) => {
                toast::show(
                    ToastKind::Error,
                    ui::t!("welcome.recent.toast.locate_failed", error = error),
                    window,
                    cx,
                );
                return;
            }
        };
        let id = self.record.id.clone();
        let mut relocated = None;
        crate::update_settings(cx, |settings| {
            relocated = projects::relocate_repo(&mut settings.projects, &id, &old, &root);
        });
        let Some(relocated) = relocated else {
            return;
        };
        if relocated == Relocated::Duplicate {
            // The project has this folder already: the missing row stays.
            toast::show(
                ToastKind::Error,
                ui::t!("projects.add.error_duplicate", name = repo_name(&root)),
                window,
                cx,
            );
            return;
        }
        if relocated == Relocated::Unchanged {
            // The same folder: nothing in the record changes, so look at it again.
            self.probes.remove(&old);
            if self.current_path() == Some(old.as_path()) {
                self.begin_switch(old, window, cx);
            } else {
                self.probe_added(vec![old], window, cx);
            }
        }
        toast::show(
            ToastKind::Ok,
            ui::t!(
                "projects.repo.located",
                name = repo_name(&root),
                path = display_path(&root, home.as_deref())
            ),
            window,
            cx,
        );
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
        let chrome = match &self.chrome_cache {
            Some(chrome) => chrome.clone(),
            None => {
                let chrome = self.chrome(cx);
                self.chrome_cache = Some(chrome.clone());
                chrome
            }
        };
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
            self.repo_bounds.clone(),
            open,
            cx,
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
            .child(project_panel::git_status_item(
                git_label(&self.git),
                git_tooltip(&self.git),
                self.workspace.clone(),
                colors,
            ));
        let remove_weak = cx.weak_entity();
        let on_remove: CallbackFn = Rc::new(move |window, cx| {
            remove_weak
                .update(cx, |session, cx| session.remove_missing(window, cx))
                .ok();
        });
        let locate_weak = cx.weak_entity();
        let locate_path = path.clone();
        let on_locate: CallbackFn = Rc::new(move |window, cx| {
            let path = locate_path.clone();
            locate_weak
                .update(cx, |session, cx| session.locate(path, window, cx))
                .ok();
        });
        let tabs_layout = chrome.layout == ProjectLayout::Tabs;
        let strip = tabs_layout.then(|| project_panel::tabs_strip(&chrome, cx.entity_id(), colors));
        let sidebar = div()
            .w(px(crate::settings::SIDEBAR_WIDTH_DEFAULT))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(colors.sidebar)
            .border_r_1()
            .border_color(colors.border)
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .px(px(6.))
                    .pt(px(10.))
                    .pb(px(4.))
                    .child(project_panel::overview_nav_row(&chrome, colors)),
            )
            .child(project_panel::panel(
                &chrome,
                None,
                cx.theme().row_height,
                colors,
            ));
        let main = div().flex_1().min_w_0().h_full().flex();
        let main = if self.overview_active {
            main.child(self.overview.clone())
        } else {
            main.items_center()
                .justify_center()
                .child(project_panel::missing_state(
                    name.clone(),
                    &path,
                    on_locate,
                    on_remove,
                    colors,
                ))
        };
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
            .children(strip)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .when(!tabs_layout, |body| body.child(sidebar))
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

    /// How many times the shown view was handed the chrome.
    #[cfg(test)]
    pub(crate) fn flushes_for_test(&self) -> usize {
        self.flushes
    }

    /// Whether the Overview takes the centre.
    #[cfg(test)]
    pub(crate) fn overview_active_for_test(&self) -> bool {
        self.overview_active
    }

    #[cfg(test)]
    pub(crate) fn overview_for_test(&self) -> Entity<ProjectOverview> {
        self.overview.clone()
    }

    /// The bulk run in progress and the states of the last ones.
    #[cfg(test)]
    pub(crate) fn bulk_view_for_test(&self) -> project_bulk::BulkView {
        self.bulk.view()
    }

    /// The last finished bulk run.
    #[cfg(test)]
    pub(crate) fn last_bulk_for_test(&self) -> Option<project_bulk::LastRun> {
        self.bulk.last_run().cloned()
    }

    /// What the status reader last found at `path`.
    #[cfg(test)]
    pub(crate) fn status_for_test(&self, path: &Path, cx: &App) -> Option<RepoStatus> {
        self.status.read(cx).status(path).cloned()
    }

    /// The repositories the banner lists.
    #[cfg(test)]
    pub(crate) fn found_for_test(&self) -> Vec<PathBuf> {
        self.found.iter().map(|repo| repo.path.clone()).collect()
    }

    #[cfg(test)]
    pub(crate) fn add_dialog_for_test(&self) -> Option<Entity<AddRepoDialog>> {
        self.add_dialog.clone()
    }

    #[cfg(test)]
    pub(crate) fn found_dialog_for_test(&self) -> Option<Entity<NewFoundDialog>> {
        self.found_dialog.clone()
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
        open_in(None, paths, cx)
    }

    /// Opens a project that was scanned from `folder`.
    fn open_in(folder: Option<PathBuf>, paths: &[PathBuf], cx: &mut TestAppContext) -> Window {
        let id = test_support::seed_project_in(cx, "web", folder, paths);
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
    fn opening_a_repository_in_a_new_window_keeps_the_last_project(cx: &mut TestAppContext) {
        let (a, b) = (repo("newwin-a"), repo("newwin-b"));
        let mut win = open(&[&a, &b], cx);
        assert_eq!(win.last_project(), Some(win.id.clone()));
        let path = b.path().to_path_buf();
        win.cx.update(|window, cx| {
            win.workspace.update(cx, |workspace, cx| {
                workspace.open_repository_window(path, window, cx)
            })
        });
        win.cx.run_until_parked();
        assert_eq!(
            win.last_project(),
            Some(win.id.clone()),
            "the project is still the one to reopen"
        );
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

    /// Sets the layout setting.
    fn set_layout(win: &mut Window, layout: ProjectLayout) {
        win.cx.update(|_, cx| {
            crate::update_settings(cx, |settings| settings.project_layout = layout)
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
    }

    /// Hides the tab of `path` through the settings, as the strip does.
    fn hide(win: &mut Window, path: &Path) -> projects::HideTab {
        let (id, path) = (win.id.clone(), path.to_path_buf());
        let mut outcome = None;
        win.cx.update(|_, cx| {
            crate::update_settings(cx, |settings| {
                outcome = Some(projects::hide_tab(&mut settings.projects, &id, &path));
            })
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        outcome.expect("the settings closure ran")
    }

    fn dispatch_cycle(win: &mut Window, forward: bool) {
        win.cx.update(|window, cx| {
            if forward {
                window.dispatch_action(Box::new(crate::workspace::NextProjectRepo), cx)
            } else {
                window.dispatch_action(Box::new(crate::workspace::PrevProjectRepo), cx)
            }
        });
        win.cx.run_until_parked();
        win.cx.run_until_parked();
    }

    #[gpui::test]
    fn the_layout_setting_switches_the_panel_and_the_strip_live(cx: &mut TestAppContext) {
        let (a, b) = (repo("lay-a"), repo("lay-b"));
        let mut win = open(&[&a, &b], cx);
        assert!(win.cx.debug_bounds("project-panel").is_some());
        assert!(win.cx.debug_bounds("project-tabs").is_none());
        let before = win.active().expect("A is shown").entity_id();

        set_layout(&mut win, ProjectLayout::Tabs);
        assert!(win.cx.debug_bounds("project-panel").is_none());
        assert!(win.cx.debug_bounds("project-tabs").is_some());
        assert!(win.cx.debug_bounds("project-tab-0").is_some());
        assert!(win.cx.debug_bounds("project-tab-1").is_some());
        assert_eq!(
            win.active().expect("A is still shown").entity_id(),
            before,
            "a layout change must not rebuild the view"
        );

        set_layout(&mut win, ProjectLayout::Panel);
        assert!(win.cx.debug_bounds("project-panel").is_some());
        assert!(win.cx.debug_bounds("project-tabs").is_none());
    }

    #[gpui::test]
    fn a_click_on_a_tab_switches_and_the_close_button_hides_it(cx: &mut TestAppContext) {
        let (a, b) = (repo("tab-a"), repo("tab-b"));
        let mut win = open(&[&a, &b], cx);
        set_layout(&mut win, ProjectLayout::Tabs);
        let second = win.cx.debug_bounds("project-tab-1").expect("tab B");
        win.cx
            .simulate_click(second.center(), gpui::Modifiers::default());
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));

        // The active tab shows its close button: hiding A leaves B alone.
        let first = win.cx.debug_bounds("project-tab-0").expect("tab A");
        win.cx
            .simulate_mouse_move(first.center(), None, gpui::Modifiers::default());
        let close = win
            .cx
            .debug_bounds("project-tab-close-0")
            .expect("A's close button");
        win.cx
            .simulate_click(close.center(), gpui::Modifiers::default());
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert!(win.cx.debug_bounds("project-tab-1").is_none());
        assert!(win.cx.debug_bounds("project-tab-0").is_some());
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert!(win.cx.debug_bounds("project-tabs-overflow").is_some());
        let hidden = win.cx.update(|_, cx| {
            crate::welcome_projects::with_projects(cx, |projects| projects[0].hidden_tabs.clone())
        });
        assert_eq!(hidden, vec![a.path().to_path_buf()]);
    }

    #[gpui::test]
    fn a_middle_click_hides_a_tab(cx: &mut TestAppContext) {
        let (a, b) = (repo("mid-a"), repo("mid-b"));
        let mut win = open(&[&a, &b], cx);
        set_layout(&mut win, ProjectLayout::Tabs);
        let second = win.cx.debug_bounds("project-tab-1").expect("tab B");
        let position = second.center();
        win.cx
            .simulate_mouse_move(position, None, gpui::Modifiers::default());
        win.cx.simulate_mouse_down(
            position,
            gpui::MouseButton::Middle,
            gpui::Modifiers::default(),
        );
        win.cx.simulate_mouse_up(
            position,
            gpui::MouseButton::Middle,
            gpui::Modifiers::default(),
        );
        win.cx.run_until_parked();
        win.cx.run_until_parked();
        assert!(
            win.cx.debug_bounds("project-tab-1").is_none(),
            "the middle click did not hide the tab"
        );
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    }

    #[gpui::test]
    fn hiding_the_last_visible_tab_is_refused(cx: &mut TestAppContext) {
        let (a, b) = (repo("last-a"), repo("last-b"));
        let mut win = open(&[&a, &b], cx);
        set_layout(&mut win, ProjectLayout::Tabs);
        assert_eq!(hide(&mut win, a.path()), projects::HideTab::Hidden);
        assert_eq!(hide(&mut win, b.path()), projects::HideTab::LastVisible);
        assert!(win.cx.debug_bounds("project-tab-0").is_some());
        assert!(win.cx.debug_bounds("project-tab-1").is_none());
    }

    #[gpui::test]
    fn ctrl_tab_cycles_the_visible_repositories(cx: &mut TestAppContext) {
        let (a, b, c) = (repo("cyc-a"), repo("cyc-b"), repo("cyc-c"));
        let mut win = open(&[&a, &b, &c], cx);
        set_layout(&mut win, ProjectLayout::Tabs);
        assert_eq!(hide(&mut win, b.path()), projects::HideTab::Hidden);

        dispatch_cycle(&mut win, true);
        assert_eq!(win.active_path(), Some(c.path().to_path_buf()));
        dispatch_cycle(&mut win, true);
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
        dispatch_cycle(&mut win, false);
        assert_eq!(win.active_path(), Some(c.path().to_path_buf()));
    }

    #[gpui::test]
    fn the_panel_layout_cycles_every_repository(cx: &mut TestAppContext) {
        let (a, b, c) = (repo("cycp-a"), repo("cycp-b"), repo("cycp-c"));
        let mut win = open(&[&a, &b, &c], cx);
        assert_eq!(hide(&mut win, b.path()), projects::HideTab::Hidden);
        dispatch_cycle(&mut win, true);
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        dispatch_cycle(&mut win, false);
        dispatch_cycle(&mut win, false);
        assert_eq!(win.active_path(), Some(c.path().to_path_buf()));
    }

    #[gpui::test]
    fn cycling_outside_a_project_does_nothing(cx: &mut TestAppContext) {
        let a = repo("cyc-none");
        cx.update(ui::init).expect("ui::init");
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        let path = a.path().to_path_buf();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_repository(path, window, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::workspace::NextProjectRepo), cx)
        });
        cx.run_until_parked();
        assert!(workspace.read_with(&cx, |w, _| w.repository_for_test().is_some()));
    }

    #[gpui::test]
    fn hiding_a_tab_keeps_the_views_and_the_active_repository(cx: &mut TestAppContext) {
        let (a, b) = (repo("keepv-a"), repo("keepv-b"));
        let mut win = open(&[&a, &b], cx);
        set_layout(&mut win, ProjectLayout::Tabs);
        win.switch(b.path());
        let view_a = win.view(a.path()).expect("A is parked");
        let view_b = win.view(b.path()).expect("B is shown");

        // The shown repository's own tab goes: it stays shown.
        assert_eq!(hide(&mut win, b.path()), projects::HideTab::Hidden);
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert_eq!(
            win.view(a.path()).map(|view| view.entity_id()),
            Some(view_a.entity_id())
        );
        assert_eq!(
            win.view(b.path()).map(|view| view.entity_id()),
            Some(view_b.entity_id())
        );
        assert_eq!(
            win.active().map(|view| view.entity_id()),
            Some(view_b.entity_id())
        );
        assert!(win.cx.debug_bounds("project-tab-1").is_none());
    }

    #[gpui::test]
    fn the_missing_state_follows_the_layout(cx: &mut TestAppContext) {
        let b = repo("misl-b");
        let missing = std::env::temp_dir().join(format!("gitwarp-misl-{}", std::process::id()));
        let mut win = open_paths(&[missing, b.path().to_path_buf()], cx);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
        assert!(win.cx.debug_bounds("project-panel").is_some());
        set_layout(&mut win, ProjectLayout::Tabs);
        assert!(win.cx.debug_bounds("project-panel").is_none());
        assert!(win.cx.debug_bounds("project-tabs").is_some());
        assert!(win.cx.debug_bounds("project-remove-missing").is_some());
        set_layout(&mut win, ProjectLayout::Panel);
        assert!(win.cx.debug_bounds("project-panel").is_some());
    }

    #[gpui::test]
    fn the_appearance_page_stores_the_layout(cx: &mut TestAppContext) {
        let (a, b) = (repo("app-a"), repo("app-b"));
        let mut win = open(&[&a, &b], cx);
        win.cx.update(|window, cx| {
            win.workspace.update(cx, |workspace, cx| {
                workspace.open_settings_at(crate::settings_ui::Page::Appearance, window, cx)
            })
        });
        win.cx.run_until_parked();
        assert!(
            win.cx
                .debug_bounds("settings-project-layout-segment-1")
                .is_some(),
            "the Repository switcher row has a Tabs segment"
        );
        assert!(win
            .cx
            .debug_bounds("settings-project-layout-segment-0")
            .is_some());
        // The group sits below the fold of the test window: scroll the page.
        win.cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(gpui::px(600.), gpui::px(300.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-400.))),
            ..Default::default()
        });
        win.cx.run_until_parked();
        let tabs = win
            .cx
            .debug_bounds("settings-project-layout-segment-1")
            .expect("the Tabs segment is still laid out");
        assert!(
            tabs.bottom() < gpui::px(620.),
            "scrolled into view: {tabs:?}"
        );
        win.cx
            .simulate_click(tabs.center(), gpui::Modifiers::default());
        win.cx.run_until_parked();
        let stored = win
            .cx
            .update(|_, cx| cx.global::<crate::AppSettings>().settings.project_layout);
        assert_eq!(stored, ProjectLayout::Tabs);
    }

    /// Clicks the element drawn under `selector`, then lets the effects run.
    fn click(win: &mut Window, selector: &'static str) {
        let bounds = win
            .cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not on screen"));
        win.cx
            .simulate_click(bounds.center(), gpui::Modifiers::default());
        settle(win);
    }

    fn settle(win: &mut Window) {
        for _ in 0..4 {
            win.cx.run_until_parked();
        }
    }

    fn changes_of(win: &mut Window, path: &Path) -> Option<usize> {
        let path = path.to_path_buf();
        win.cx.update(|_, cx| {
            win.session
                .read(cx)
                .status_for_test(&path, cx)
                .and_then(|status| status.summary())
                .map(|summary| summary.changes)
        })
    }

    #[gpui::test]
    fn panel_rows_show_the_changes_glyph_of_a_dirty_repository(cx: &mut TestAppContext) {
        let (a, b) = (repo("glyph-a"), repo("glyph-b"));
        a.make_dirty();
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        assert_eq!(changes_of(&mut win, a.path()), Some(2));
        assert_eq!(changes_of(&mut win, b.path()), Some(0));
        assert!(win.cx.debug_bounds("project-row-tail-changes-0").is_some());
        assert!(
            win.cx.debug_bounds("project-row-tail-changes-1").is_none(),
            "a clean repository has no glyph"
        );
    }

    #[gpui::test]
    fn tabs_show_the_changes_glyph_too(cx: &mut TestAppContext) {
        let (a, b) = (repo("tabglyph-a"), repo("tabglyph-b"));
        b.make_dirty();
        let mut win = open(&[&a, &b], cx);
        set_layout(&mut win, ProjectLayout::Tabs);
        settle(&mut win);
        assert!(win.cx.debug_bounds("project-tab-tail-changes-1").is_some());
        assert!(win.cx.debug_bounds("project-tab-tail-changes-0").is_none());
    }

    #[gpui::test]
    fn a_missing_folder_reads_as_missing(cx: &mut TestAppContext) {
        let b = repo("miss-b");
        let missing = std::env::temp_dir().join(format!("gitwarp-miss-st-{}", std::process::id()));
        let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
        settle(&mut win);
        let status = win
            .cx
            .update(|_, cx| win.session.read(cx).status_for_test(&missing, cx));
        assert_eq!(status, Some(RepoStatus::Missing));
    }

    #[gpui::test]
    fn the_overview_row_toggles_the_overview_and_history_leaves_it(cx: &mut TestAppContext) {
        let (a, b) = (repo("ov-a"), repo("ov-b"));
        let mut win = open(&[&a, &b], cx);
        assert!(win.cx.debug_bounds("project-overview").is_none());
        click(&mut win, "view-nav-overview");
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        assert!(win.cx.debug_bounds("project-overview").is_some());
        assert!(win.cx.debug_bounds("overview-row-1").is_some());
        // The same row leaves it again.
        click(&mut win, "view-nav-overview");
        assert!(!win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        click(&mut win, "view-nav-overview");
        click(&mut win, "view-nav-history");
        assert!(!win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        assert!(win.cx.debug_bounds("project-overview").is_none());
        // Picking a repository in the panel leaves it as well.
        click(&mut win, "view-nav-overview");
        click(&mut win, "project-row-1");
        assert!(!win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    }

    #[gpui::test]
    fn a_file_click_lands_on_the_changes_of_its_repository(cx: &mut TestAppContext) {
        let (a, b) = (repo("file-a"), repo("file-b"));
        a.make_dirty();
        b.make_dirty();
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        click(&mut win, "view-nav-overview");
        // B's second file is the untracked new.txt.
        click(&mut win, "overview-file-1-1");
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert!(!win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        let view = win.active().expect("B is shown");
        let (mode, selected) = view.read_with(&win.cx, |view, cx| view.centre_for_test(cx));
        assert_eq!(mode, crate::repo_view::ViewMode::Changes);
        assert_eq!(selected.as_deref(), Some("new.txt"));
    }

    #[gpui::test]
    fn a_double_click_on_a_row_opens_that_repositorys_history(cx: &mut TestAppContext) {
        let (a, b) = (repo("dbl-a"), repo("dbl-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        click(&mut win, "view-nav-changes");
        click(&mut win, "view-nav-overview");
        let row = win.cx.debug_bounds("overview-row-1").expect("B's row");
        win.cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: row.center(),
            modifiers: gpui::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        win.cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: row.center(),
            modifiers: gpui::Modifiers::default(),
            click_count: 1,
        });
        settle(&mut win);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        win.cx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: row.center(),
            modifiers: gpui::Modifiers::default(),
            click_count: 2,
            first_mouse: false,
        });
        win.cx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: row.center(),
            modifiers: gpui::Modifiers::default(),
            click_count: 2,
        });
        settle(&mut win);
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert!(!win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));
        let view = win.active().expect("B is shown");
        let (mode, _) = view.read_with(&win.cx, |view, cx| view.centre_for_test(cx));
        assert_eq!(mode, crate::repo_view::ViewMode::History);
    }

    #[gpui::test]
    fn switching_away_reads_the_repository_again(cx: &mut TestAppContext) {
        let (a, b) = (repo("refresh-a"), repo("refresh-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        assert_eq!(changes_of(&mut win, a.path()), Some(0));
        // Work happens in A while it is shown; the status only learns of it
        // when A is left.
        a.make_dirty();
        win.switch(b.path());
        settle(&mut win);
        assert_eq!(changes_of(&mut win, a.path()), Some(2));
    }

    #[gpui::test]
    fn a_reload_of_the_shown_view_refreshes_its_status_after_a_pause(cx: &mut TestAppContext) {
        let (a, b) = (repo("debounce-a"), repo("debounce-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        a.make_dirty();
        let view = win.active().expect("A is shown");
        // The Changes view reads the work tree again, as the file watcher makes it.
        view.update(&mut win.cx, |view, cx| view.reload_changes_for_test(cx));
        settle(&mut win);
        win.cx.executor().advance_clock(Duration::from_millis(1100));
        settle(&mut win);
        assert_eq!(changes_of(&mut win, a.path()), Some(2));
    }

    #[gpui::test]
    fn a_click_selects_a_row_and_a_group_header_folds_its_files(cx: &mut TestAppContext) {
        let (a, b) = (repo("sel-a"), repo("sel-b"));
        a.make_dirty();
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        click(&mut win, "view-nav-overview");
        let overview = win.session.read_with(&win.cx, |s, _| s.overview_for_test());
        click(&mut win, "overview-row-1");
        assert_eq!(
            overview.read_with(&win.cx, |o, _| o.selected_for_test().cloned()),
            Some(b.path().to_path_buf())
        );
        assert!(win.cx.debug_bounds("overview-file-0-0").is_some());
        click(&mut win, "overview-group-0");
        assert!(overview.read_with(&win.cx, |o, _| o.is_closed_for_test(a.path())));
        assert!(win.cx.debug_bounds("overview-file-0-0").is_none());
        click(&mut win, "overview-group-0");
        assert!(win.cx.debug_bounds("overview-file-0-0").is_some());
    }

    /// A repository with a remote it tracks.
    fn tracked(name: &str) -> (TempRepo, test_support::BareRemote) {
        let repo = repo(name);
        let remote = test_support::BareRemote::new(name);
        repo.track(&remote);
        (repo, remote)
    }

    fn start_bulk_run(win: &mut Window, kind: BulkKind, ids: Option<Vec<PathBuf>>) {
        let weak = win.session.downgrade();
        win.cx
            .update(|window, cx| ProjectSession::request_bulk(&weak, kind, ids, window, cx));
    }

    fn toast_texts(win: &mut Window) -> Vec<String> {
        win.cx.update(|window, cx| {
            toast::toasts(window, cx)
                .into_iter()
                .map(|toast| toast.message.to_string())
                .collect()
        })
    }

    fn bulk_view(win: &mut Window) -> project_bulk::BulkView {
        win.session
            .read_with(&win.cx, |s, _| s.bulk_view_for_test())
    }

    fn dispatch(win: &mut Window, action: impl gpui::Action) {
        win.cx
            .update(|window, cx| window.dispatch_action(Box::new(action), cx));
        settle(win);
    }

    #[gpui::test]
    fn the_project_menu_actions_reach_the_session(cx: &mut TestAppContext) {
        use crate::workspace::{
            AddRepositoryToProject, CloseProject, FetchAllRepos, OpenProjectOverview,
        };
        let ((a, _ra), (b, _rb)) = (tracked("menu-act-a"), tracked("menu-act-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);

        dispatch(&mut win, OpenProjectOverview);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.overview_active_for_test()));

        dispatch(&mut win, AddRepositoryToProject);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.add_dialog_for_test().is_some()));

        dispatch(&mut win, FetchAllRepos);
        let last = win
            .session
            .read_with(&win.cx, |s, _| s.last_bulk_for_test())
            .expect("Fetch All ran over the project");
        assert_eq!(last.kind, BulkKind::Fetch);
        assert_eq!(last.ids.len(), 2);

        dispatch(&mut win, CloseProject);
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
    }

    #[gpui::test]
    fn cancelling_a_run_clears_the_running_states_and_says_so(cx: &mut TestAppContext) {
        let ((a, _ra), (b, _rb)) = (tracked("cancel-a"), tracked("cancel-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        start_bulk_run(&mut win, BulkKind::Pull, None);
        let view = bulk_view(&mut win);
        let run = view.active.expect("the run started");
        assert_eq!((run.kind, run.total), (BulkKind::Pull, 2));
        for path in [a.path(), b.path()] {
            assert_eq!(
                view.cells.get(path),
                Some(&project_bulk::CellState::Running(BulkKind::Pull))
            );
        }
        let shown = win.active().expect("A is shown");
        assert!(
            shown.read_with(&win.cx, |view, cx| view.network_busy(cx)),
            "the repository being processed is marked busy"
        );

        let weak = win.session.downgrade();
        win.cx
            .update(|window, cx| ProjectSession::request_cancel_bulk(&weak, window, cx));
        let view = bulk_view(&mut win);
        assert!(view.active.is_none());
        assert!(view.cells.is_empty(), "no repository keeps a running state");
        assert!(
            shown.read_with(&win.cx, |view, cx| view.network_busy(cx)),
            "the repository stays locked until its git process has stopped"
        );
        assert!(toast_texts(&mut win).contains(&"Pull cancelled".to_owned()));

        // What the cancelled jobs report afterwards is ignored, and unlocks.
        settle(&mut win);
        assert!(!shown.read_with(&win.cx, |view, cx| view.network_busy(cx)));
        assert!(bulk_view(&mut win).cells.is_empty());
        let texts = toast_texts(&mut win);
        assert_eq!(
            texts.iter().filter(|text| text.contains("Pull")).count(),
            1,
            "only the cancelled toast: {texts:?}"
        );
    }

    #[gpui::test]
    fn the_selection_changes_the_labels_of_the_bulk_buttons(cx: &mut TestAppContext) {
        let (a, b) = (repo("label-a"), repo("label-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        let overview = win.session.read_with(&win.cx, |s, _| s.overview_for_test());
        let labels = |win: &mut Window| {
            overview.read_with(&win.cx, |overview, cx| overview.button_labels_for_test(cx))
        };
        assert_eq!(labels(&mut win), ["Fetch all", "Pull all", "Push all"]);
        let toggle = |win: &mut Window, path: &Path| {
            let path = path.to_path_buf();
            overview.update(&mut win.cx, |overview, cx| {
                overview.toggle_checked_for_test(&path, cx)
            });
        };
        toggle(&mut win, a.path());
        assert_eq!(
            labels(&mut win),
            ["Fetch 1 selected", "Pull 1 selected", "Push 1 selected"]
        );
        // Everything checked is no subset: back to "all".
        toggle(&mut win, b.path());
        assert_eq!(labels(&mut win), ["Fetch all", "Pull all", "Push all"]);
        assert_eq!(
            overview.read_with(&win.cx, |o, _| o.checked_for_test()),
            [a.path().to_path_buf(), b.path().to_path_buf()]
        );
    }

    #[gpui::test]
    fn a_run_of_one_parked_repository_ends_with_its_name_and_message(cx: &mut TestAppContext) {
        let ((a, _ra), (b, _rb)) = (tracked("one-a"), tracked("one-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        start_bulk_run(
            &mut win,
            BulkKind::Fetch,
            Some(vec![b.path().to_path_buf()]),
        );
        settle(&mut win);
        let name = repo_name(b.path());
        assert!(
            toast_texts(&mut win).contains(&format!("{name}: Up to date")),
            "{:?}",
            toast_texts(&mut win)
        );
        let view = bulk_view(&mut win);
        assert!(view.active.is_none());
        assert_eq!(
            view.cells.get(b.path()),
            Some(&project_bulk::CellState::Done(RepoOutcome::UpToDate(
                "Up to date".to_owned()
            )))
        );
        assert!(!view.cells.contains_key(a.path()), "A took no part");
        let shown = win.active().expect("A is shown");
        assert!(!shown.read_with(&win.cx, |view, cx| view.network_busy(cx)));
    }

    /// Shows `path` without waiting for anything (a probe would let the run end).
    fn activate_now(win: &mut Window, path: &Path) {
        let path = path.to_path_buf();
        let session = win.session.clone();
        win.cx.update(|window, cx| {
            session.update(cx, |session, cx| session.activate(path, window, cx))
        });
    }

    #[gpui::test]
    fn a_view_built_during_a_bulk_run_is_marked_busy(cx: &mut TestAppContext) {
        let ((a, _ra), (b, _rb)) = (tracked("late-a"), tracked("late-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        start_bulk_run(&mut win, BulkKind::Pull, None);
        assert!(win.view(b.path()).is_none(), "B has no view yet");
        activate_now(&mut win, b.path());
        let view = win.view(b.path()).expect("B's view was built");
        assert!(
            view.read_with(&win.cx, |view, cx| view.network_busy(cx)),
            "a second git process could start in B"
        );
        settle(&mut win);
        assert!(!view.read_with(&win.cx, |view, cx| view.network_busy(cx)));
    }

    #[gpui::test]
    fn fetch_all_counts_as_the_views_last_fetch(cx: &mut TestAppContext) {
        let ((a, _ra), (b, _rb)) = (tracked("lf-a"), tracked("lf-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        let view = win.active().expect("A is shown");
        assert!(view
            .read_with(&win.cx, |v, _| v.last_fetch_for_test())
            .is_none());
        start_bulk_run(&mut win, BulkKind::Fetch, None);
        settle(&mut win);
        assert!(
            view.read_with(&win.cx, |v, _| v.last_fetch_for_test())
                .is_some(),
            "a switch back would fetch again"
        );
    }

    #[gpui::test]
    fn a_new_run_skips_a_repository_whose_cancelled_job_still_stops(cx: &mut TestAppContext) {
        let ((a, _ra), (b, _rb)) = (tracked("drain-a"), tracked("drain-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        start_bulk_run(&mut win, BulkKind::Pull, None);
        let weak = win.session.downgrade();
        win.cx
            .update(|window, cx| ProjectSession::request_cancel_bulk(&weak, window, cx));
        start_bulk_run(&mut win, BulkKind::Fetch, None);
        settle(&mut win);
        let last = win
            .session
            .read_with(&win.cx, |s, _| s.last_bulk_for_test())
            .expect("the second run ended");
        assert_eq!(last.kind, BulkKind::Fetch);
        assert!(
            last.results
                .iter()
                .all(|(_, outcome)| matches!(outcome, RepoOutcome::Skipped(_))),
            "{:?}",
            last.results
        );
        // Once the cancelled jobs ended, the views are free again.
        let shown = win.active().expect("A is shown");
        assert!(!shown.read_with(&win.cx, |view, cx| view.network_busy(cx)));
        let draining = win
            .session
            .read_with(&win.cx, |s, _| s.bulk.is_draining(a.path()));
        assert!(!draining);
    }

    #[gpui::test]
    fn retry_failed_runs_only_the_failed_repositories(cx: &mut TestAppContext) {
        let ((a, _ra), (b, rb)) = (tracked("retry-a"), tracked("retry-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        // B's remote vanishes: pulling it fails, A's pull is up to date.
        let moved = rb.path().with_extension("moved");
        std::fs::rename(rb.path(), &moved).unwrap();
        start_bulk_run(&mut win, BulkKind::Pull, None);
        settle(&mut win);
        let last = win
            .session
            .read_with(&win.cx, |s, _| s.last_bulk_for_test())
            .expect("the run ended");
        assert_eq!(last.ids, [a.path().to_path_buf(), b.path().to_path_buf()]);
        assert_eq!(
            project_bulk::retry_failed(&last.results),
            [b.path().to_path_buf()]
        );
        let texts = toast_texts(&mut win);
        assert!(
            texts.contains(&"Pulled 0 of 2 · 1 up to date · 0 skipped · 1 failed".to_owned()),
            "{texts:?}"
        );
        let has_details = win.cx.update(|window, cx| {
            toast::toasts(window, cx).iter().any(|toast| {
                toast
                    .body
                    .as_ref()
                    .and_then(|body| body.action.as_ref())
                    .is_some_and(|action| action.label == "Details")
            })
        });
        assert!(has_details, "the summary toast offers Details");
        // The failed repository (not the other one) carries the error glyph.
        assert!(win.cx.debug_bounds("project-row-tail-failed-1").is_some());
        assert!(win.cx.debug_bounds("project-row-tail-failed-0").is_none());
        set_layout(&mut win, ProjectLayout::Tabs);
        assert!(win.cx.debug_bounds("project-tab-tail-failed-1").is_some());
        set_layout(&mut win, ProjectLayout::Panel);

        // The remote is back; retrying touches B alone.
        std::fs::rename(&moved, rb.path()).unwrap();
        let a_before = bulk_view(&mut win).cells.get(a.path()).cloned();
        start_bulk_run(
            &mut win,
            BulkKind::Pull,
            Some(project_bulk::retry_failed(&last.results)),
        );
        settle(&mut win);
        let again = win
            .session
            .read_with(&win.cx, |s, _| s.last_bulk_for_test())
            .expect("the retry ended");
        assert_eq!(again.ids, [b.path().to_path_buf()]);
        assert!(!again.results[0].1.is_failed());
        assert!(
            win.cx.debug_bounds("project-row-tail-failed-1").is_none(),
            "a later successful run clears the glyph"
        );
        assert_eq!(bulk_view(&mut win).cells.get(a.path()).cloned(), a_before);
    }

    #[gpui::test]
    fn a_second_run_is_refused_while_one_goes(cx: &mut TestAppContext) {
        let ((a, _ra), (b, _rb)) = (tracked("busy2-a"), tracked("busy2-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        start_bulk_run(&mut win, BulkKind::Fetch, None);
        start_bulk_run(&mut win, BulkKind::Pull, None);
        assert_eq!(
            bulk_view(&mut win).active.map(|run| run.kind),
            Some(BulkKind::Fetch)
        );
        assert!(toast_texts(&mut win).contains(&"Another operation is running".to_owned()));
        settle(&mut win);
        assert!(bulk_view(&mut win).active.is_none());
    }

    #[gpui::test]
    fn the_panel_header_has_fetch_all_and_pull_all(cx: &mut TestAppContext) {
        let (a, b) = (repo("hdr-a"), repo("hdr-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        assert!(win.cx.debug_bounds("project-panel-fetch-all").is_some());
        assert!(win.cx.debug_bounds("project-panel-pull-all").is_some());
        set_layout(&mut win, ProjectLayout::Tabs);
        assert!(win.cx.debug_bounds("project-tabs-fetch-all").is_some());
        assert!(win.cx.debug_bounds("project-tabs-pull-all").is_some());
    }

    /* ----------------------- project management ----------------------- */

    /// A folder for scanned repositories, removed on drop.
    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("gitwarp-tree-{name}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).expect("create the tree");
            Self(projects::canonical_root(&root))
        }

        /// A repository with a commit at `name` below the folder.
        fn repo(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            git_core::Repo::init(test_support::git(), &path).expect("init");
            commit(&path, "a.txt", "one");
            path
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn run_action(win: &mut Window, action: ProjectAction) {
        let weak = win.session.downgrade();
        win.cx
            .update(|window, cx| ProjectSession::request_action(&weak, action, window, cx));
        settle(win);
    }

    fn stored_project(win: &mut Window) -> ProjectRecord {
        let id = win.id.clone();
        win.cx.update(|_, cx| {
            crate::welcome_projects::with_projects(cx, |projects| {
                projects
                    .iter()
                    .find(|project| project.id == id)
                    .cloned()
                    .expect("the project is stored")
            })
        })
    }

    fn stored_paths(win: &mut Window) -> Vec<PathBuf> {
        stored_project(win)
            .repos
            .into_iter()
            .map(|repo| repo.path)
            .collect()
    }

    fn found(win: &mut Window) -> Vec<PathBuf> {
        win.session.read_with(&win.cx, |s, _| s.found_for_test())
    }

    #[gpui::test]
    fn removing_the_last_repository_is_refused(cx: &mut TestAppContext) {
        let a = repo("last-a");
        let mut win = open(&[&a], cx);
        let path = a.path().to_path_buf();
        win.session
            .update_in(&mut win.cx, |s, window, cx| s.remove_repo(path, window, cx));
        settle(&mut win);
        assert!(toast_texts(&mut win).contains(
            &"A project keeps at least one repository. Remove the project instead.".to_owned()
        ));
        assert_eq!(stored_paths(&mut win), vec![a.path().to_path_buf()]);
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    }

    #[gpui::test]
    fn removing_the_shown_repository_switches_to_another_and_says_so(cx: &mut TestAppContext) {
        let (a, b) = (repo("rmc-a"), repo("rmc-b"));
        let mut win = open(&[&a, &b], cx);
        let path = a.path().to_path_buf();
        let name = repo_name(&path);
        win.session
            .update_in(&mut win.cx, |s, window, cx| s.remove_repo(path, window, cx));
        settle(&mut win);
        assert!(toast_texts(&mut win).contains(&format!(
            "Removed {name} from web. The folder on disk is not touched."
        )));
        assert_eq!(stored_paths(&mut win), vec![b.path().to_path_buf()]);
        assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
        assert!(a.path().is_dir(), "the folder on disk stays");
    }

    #[gpui::test]
    fn the_add_dialog_enables_its_button_only_for_a_valid_folder(cx: &mut TestAppContext) {
        let (a, b) = (repo("add-a"), repo("add-b"));
        let plain = std::env::temp_dir().join(format!("gitwarp-plain-{}", std::process::id()));
        std::fs::create_dir_all(&plain).expect("create the plain folder");
        let mut win = open(&[&a], cx);
        run_action(&mut win, ProjectAction::AddRepo);
        let dialog = win
            .session
            .read_with(&win.cx, |s, _| s.add_dialog_for_test())
            .expect("the dialog is open");
        let can_add = |win: &mut Window| dialog.read_with(&win.cx, |d, _| d.can_add());
        assert!(!can_add(&mut win), "nothing typed yet");

        for (folder, expected) in [
            (plain.clone(), false),
            (a.path().to_path_buf(), false),
            (b.path().to_path_buf(), true),
        ] {
            dialog.update(&mut win.cx, |d, cx| d.set_folder(folder, cx));
            settle(&mut win);
            assert_eq!(can_add(&mut win), expected);
        }

        // Adding appends the row and reads its status; the window stays put.
        win.cx
            .update(|window, cx| dialog.update(cx, |d, cx| d.submit(window, cx)));
        settle(&mut win);
        let added = projects::canonical_root(b.path());
        assert_eq!(
            stored_paths(&mut win),
            vec![a.path().to_path_buf(), added.clone()]
        );
        assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
        assert!(win
            .cx
            .update(|_, cx| win.session.read(cx).status_for_test(&added, cx))
            .is_some());
        let name = repo_name(&added);
        assert!(toast_texts(&mut win).contains(&format!("Added {name} to web")));
        let _ = std::fs::remove_dir_all(&plain);
    }

    /// A repository stored through a symlink (as macOS `/var` is) is still
    /// recognised as already in the project.
    #[cfg(unix)]
    #[gpui::test]
    fn the_add_dialog_sees_a_repository_stored_through_a_symlink(cx: &mut TestAppContext) {
        let a = repo("add-link");
        let link = std::env::temp_dir().join(format!("gitwarp-link-{}", std::process::id()));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(a.path(), &link).expect("create the symlink");
        let mut win = open_paths(std::slice::from_ref(&link), cx);
        run_action(&mut win, ProjectAction::AddRepo);
        let dialog = win
            .session
            .read_with(&win.cx, |s, _| s.add_dialog_for_test())
            .expect("the dialog is open");
        dialog.update(&mut win.cx, |d, cx| {
            d.set_folder(a.path().to_path_buf(), cx)
        });
        settle(&mut win);
        assert!(!dialog.read_with(&win.cx, |d, _| d.can_add()));
        let _ = std::fs::remove_file(&link);
    }

    #[gpui::test]
    fn a_rescan_shows_the_banner_and_add_adds_the_new_repository(cx: &mut TestAppContext) {
        let tree = Tree::new("rescan");
        let a = tree.repo("a");
        let mut win = open_in(Some(tree.0.clone()), std::slice::from_ref(&a), cx);
        assert!(found(&mut win).is_empty(), "nothing is new yet");
        assert!(win.cx.debug_bounds("project-found").is_none());

        let b = tree.repo("b");
        run_action(&mut win, ProjectAction::Rescan);
        assert_eq!(found(&mut win), vec![b.clone()]);
        assert!(win.cx.debug_bounds("project-found").is_some());
        let texts = toast_texts(&mut win);
        assert!(texts.iter().any(|text| text.starts_with("Scanning ")));
        assert!(texts.contains(&"1 new repository found".to_owned()));

        run_action(&mut win, ProjectAction::AddFound);
        let dialog = win
            .session
            .read_with(&win.cx, |s, _| s.found_dialog_for_test())
            .expect("the dialog is open");
        win.cx
            .update(|window, cx| dialog.update(cx, |d, cx| d.submit(window, cx)));
        settle(&mut win);
        assert_eq!(stored_paths(&mut win), vec![a.clone(), b.clone()]);
        assert!(found(&mut win).is_empty());
        assert!(win.cx.debug_bounds("project-found").is_none());
        assert_eq!(win.active_path(), Some(a));
    }

    #[gpui::test]
    fn dismissing_the_banner_persists_and_hides_those_repositories(cx: &mut TestAppContext) {
        let tree = Tree::new("dismiss");
        let a = tree.repo("a");
        let mut win = open_in(Some(tree.0.clone()), &[a], cx);
        let b = tree.repo("b");
        run_action(&mut win, ProjectAction::Rescan);
        assert_eq!(found(&mut win), vec![b.clone()]);

        run_action(&mut win, ProjectAction::DismissFound);
        assert!(found(&mut win).is_empty());
        assert_eq!(stored_project(&mut win).dismissed_found, vec![b]);

        run_action(&mut win, ProjectAction::Rescan);
        assert!(found(&mut win).is_empty(), "dismissed stays out");
        assert!(toast_texts(&mut win).contains(&"No new repositories".to_owned()));
    }

    #[gpui::test]
    fn the_scan_on_open_is_silent_and_shows_the_banner(cx: &mut TestAppContext) {
        let tree = Tree::new("onopen");
        let a = tree.repo("a");
        let b = tree.repo("b");
        let mut win = open_in(Some(tree.0.clone()), &[a], cx);
        settle(&mut win);
        assert_eq!(found(&mut win), vec![b]);
        assert!(win.cx.debug_bounds("project-found").is_some());
        assert!(
            toast_texts(&mut win).is_empty(),
            "no toast for the silent scan"
        );
    }

    #[gpui::test]
    fn locate_relocates_a_missing_repository_and_shows_it_live(cx: &mut TestAppContext) {
        let (b, c) = (repo("loc-b"), repo("loc-c"));
        let missing = std::env::temp_dir().join(format!("gitwarp-loc-gone-{}", std::process::id()));
        let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
        assert!(win.cx.debug_bounds("project-locate-missing").is_some());

        // A folder that is no repository is refused.
        let plain = std::env::temp_dir();
        win.session.update_in(&mut win.cx, |s, window, cx| {
            s.finish_locate(
                missing.clone(),
                plain,
                LocateOutcome::NotRepository,
                window,
                cx,
            )
        });
        settle(&mut win);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.shows_missing_for_test()));

        let root = c.path().to_path_buf();
        let (old, picked) = (missing.clone(), root.clone());
        win.session.update_in(&mut win.cx, |s, window, cx| {
            s.finish_locate(
                old,
                picked.clone(),
                LocateOutcome::Repository(picked),
                window,
                cx,
            )
        });
        settle(&mut win);
        assert_eq!(
            stored_paths(&mut win),
            vec![root.clone(), b.path().to_path_buf()]
        );
        assert!(!win
            .session
            .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
        assert_eq!(win.active_path(), Some(root.clone()));
        assert!(toast_texts(&mut win)
            .iter()
            .any(|text| text.starts_with(&format!("Located {}: ", repo_name(&root)))));
    }

    #[test]
    fn the_rescan_toast_carries_the_truncated_note() {
        assert_eq!(
            rescan_toast_text("No new repositories", false),
            "No new repositories"
        );
        let text = rescan_toast_text("No new repositories", true);
        assert!(text.starts_with("No new repositories "), "{text}");
        assert!(text.contains("the scan stopped early"), "{text}");
    }

    #[gpui::test]
    fn a_truncated_manual_rescan_says_so_in_its_toast(cx: &mut TestAppContext) {
        let (a, b) = (repo("trunc-a"), repo("trunc-b"));
        let mut win = open(&[&a, &b], cx);
        win.session.update_in(&mut win.cx, |s, window, cx| {
            let generation = s.rescan_generation;
            s.finish_rescan(
                generation,
                Scanned::Repos {
                    repos: Vec::new(),
                    truncated: true,
                },
                true,
                window,
                cx,
            )
        });
        let texts = toast_texts(&mut win);
        assert!(
            texts
                .iter()
                .any(|text| text.starts_with("No new repositories ")
                    && text.contains("the scan stopped early")),
            "{texts:?}"
        );
    }

    #[gpui::test]
    fn locating_onto_a_folder_of_the_project_is_a_duplicate_error(cx: &mut TestAppContext) {
        let b = repo("locdup-b");
        let missing =
            std::env::temp_dir().join(format!("gitwarp-locdup-gone-{}", std::process::id()));
        let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
        let root = b.path().to_path_buf();
        let picked = root.clone();
        let old = missing.clone();
        win.session.update_in(&mut win.cx, |s, window, cx| {
            s.finish_locate(
                old,
                picked.clone(),
                LocateOutcome::Repository(picked),
                window,
                cx,
            )
        });
        settle(&mut win);
        assert_eq!(stored_paths(&mut win), vec![missing, root.clone()]);
        assert!(win
            .session
            .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
        let texts = toast_texts(&mut win);
        assert!(
            texts.contains(&format!("{} is already in this project.", repo_name(&root))),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|text| text.starts_with("Located")));
    }

    #[gpui::test]
    fn a_run_with_no_runnable_repository_says_why(cx: &mut TestAppContext) {
        let gone = |tag: &str| {
            std::env::temp_dir().join(format!("gitwarp-allgone-{tag}-{}", std::process::id()))
        };
        let mut win = open_paths(&[gone("a"), gone("b")], cx);
        start_bulk_run(&mut win, BulkKind::Fetch, None);
        settle(&mut win);
        let texts = toast_texts(&mut win);
        assert!(
            texts
                .iter()
                .any(|text| text.contains("cannot start: all folders are missing")),
            "{texts:?}"
        );
        assert!(!bulk_view(&mut win).busy());
    }

    #[gpui::test]
    fn remove_project_from_the_window_returns_to_welcome(cx: &mut TestAppContext) {
        let (a, b) = (repo("rp-a"), repo("rp-b"));
        let mut win = open(&[&a, &b], cx);
        run_action(&mut win, ProjectAction::RemoveProject);
        assert!(
            win.workspace
                .read_with(&win.cx, |w, _| w.welcome_for_test().is_none()),
            "nothing happens before the confirmation"
        );
        win.cx.update(crate::confirm_dialog::confirm_last_for_test);
        settle(&mut win);
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
        assert!(win.cx.update(|_, cx| {
            crate::welcome_projects::with_projects(cx, <[ProjectRecord]>::is_empty)
        }));
        assert_eq!(win.last_project(), None);
    }

    #[gpui::test]
    fn close_project_returns_to_welcome_and_keeps_the_project(cx: &mut TestAppContext) {
        let (a, b) = (repo("cp-a"), repo("cp-b"));
        let mut win = open(&[&a, &b], cx);
        run_action(&mut win, ProjectAction::Close);
        assert!(win
            .workspace
            .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
        assert_eq!(
            win.cx.update(|_, cx| {
                crate::welcome_projects::with_projects(cx, <[ProjectRecord]>::len)
            }),
            1
        );
    }

    #[gpui::test]
    fn the_project_menu_lists_its_entries_by_context(cx: &mut TestAppContext) {
        let tree = Tree::new("menu");
        let a = tree.repo("a");
        let mut win = open_in(Some(tree.0.clone()), std::slice::from_ref(&a), cx);
        let labels = |win: &mut Window, top: bool| -> Vec<String> {
            let entries = win.session.update_in(&mut win.cx, |s, _, cx| {
                let chrome = s.chrome(cx);
                project_panel::project_entries(&chrome, top, cx)
            });
            entries
                .into_iter()
                .filter_map(|entry| match entry {
                    ui::MenuEntry::Item(item) => Some(item.label.to_string()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            labels(&mut win, false),
            [
                "Push all",
                "Add repository…",
                "Rescan folder",
                "Rename project…",
                "Open overview",
                "Switch Project…",
                "Close project",
                "Remove project…"
            ]
        );
        let top = labels(&mut win, true);
        assert_eq!(&top[..3], ["Fetch all", "Pull all", "Push all"]);

        // Without a folder there is nothing to rescan.
        let b = repo("menu-b");
        let mut win = open(&[&b], cx);
        assert!(!labels(&mut win, false).contains(&"Rescan folder".to_owned()));
    }

    #[gpui::test]
    fn the_tab_layout_has_a_plus_button_and_the_banner_moves_to_the_overview(
        cx: &mut TestAppContext,
    ) {
        let tree = Tree::new("tabsban");
        let a = tree.repo("a");
        let b = tree.repo("b");
        let mut win = open_in(Some(tree.0.clone()), &[a], cx);
        settle(&mut win);
        assert_eq!(found(&mut win), vec![b]);
        set_layout(&mut win, ProjectLayout::Tabs);
        assert!(win.cx.debug_bounds("project-tabs-add").is_some());
        assert!(
            win.cx.debug_bounds("project-found").is_none(),
            "no panel, no banner outside the Overview"
        );
        let weak = win.session.downgrade();
        win.cx
            .update(|window, cx| ProjectSession::request_overview(&weak, true, window, cx));
        settle(&mut win);
        assert!(win.cx.debug_bounds("project-found").is_some());
    }

    #[gpui::test]
    fn pushes_of_one_cycle_reach_the_shown_view_once(cx: &mut TestAppContext) {
        let (a, b) = (repo("co-a"), repo("co-b"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        let before = win.session.read_with(&win.cx, |s, _| s.flushes_for_test());
        win.session.update_in(&mut win.cx, |session, _, cx| {
            for _ in 0..5 {
                session.push_chrome(cx);
            }
        });
        settle(&mut win);
        let after = win.session.read_with(&win.cx, |s, _| s.flushes_for_test());
        assert_eq!(after - before, 1, "five requests, one flush");
    }

    #[gpui::test]
    fn a_parked_view_gets_the_current_chrome_when_it_is_shown(cx: &mut TestAppContext) {
        let (a, b, c) = (repo("pk-a"), repo("pk-b"), repo("pk-c"));
        let mut win = open(&[&a, &b], cx);
        settle(&mut win);
        win.switch(b.path());
        settle(&mut win);
        let parked = win.view(a.path()).expect("A is parked, built");
        let rows = |win: &mut Window, view: &Entity<RepositoryView>| {
            view.read_with(&win.cx, |view, _| view.project_rows_for_test())
        };
        assert_eq!(rows(&mut win, &parked), Some((a.path().to_path_buf(), 2)));
        let added = vec![c.path().to_path_buf()];
        win.cx.update(|window, cx| {
            win.session
                .update(cx, |session, cx| session.add_repos(added, window, cx))
        });
        settle(&mut win);
        let shown = win.active().expect("B is shown");
        assert_eq!(rows(&mut win, &shown), Some((b.path().to_path_buf(), 3)));
        assert_eq!(
            rows(&mut win, &parked),
            Some((a.path().to_path_buf(), 2)),
            "a parked view is not pushed to"
        );
        win.switch(a.path());
        settle(&mut win);
        assert_eq!(rows(&mut win, &parked), Some((a.path().to_path_buf(), 3)));
    }
}
