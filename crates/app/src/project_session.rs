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
mod tests;
