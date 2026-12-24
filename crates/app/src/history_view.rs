//! The history screen: column header + commit graph and commit list, loaded in
//! the background and painted through a virtualized list (only visible rows are
//! built).
//!
//! The view also owns the repository metadata the shell needs — HEAD and the
//! refs — because it is the view that opens the [`Repo`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{
    actions, container_query, div, point, px, App, AsyncApp, ClipboardItem, Context, EventEmitter,
    FocusHandle, IntoElement, Pixels, Point, Render, ScrollStrategy, SharedString, Task,
    UniformListScrollHandle, WeakEntity, Window,
};

use forge::ServiceKind;
use git_core::{
    BranchLog, CommitInfo, Error, Git, Head, LogKiller, LogOptions, LogStream, Oid, Operation, Ref,
    Repo,
};
use git_graph::{ColumnGeometry, GraphBuilder, IdleLanes, Row};
use ui::{menu, ActiveTheme, IconName, MenuEntry, MenuItem, RefKind};

use crate::format::unix_now;
use crate::graph_paint::content_width;
use crate::history_search::{self, Query};
use crate::history_state::{Failure, LoadState};
use crate::ref_ops::{CardRefKind, CommitCard, RefAction};

/// What the history row menu asks the shell to do.
pub(crate) type RefActionHandler = Rc<dyn Fn(RefAction, &mut Window, &mut App)>;

/// What the shell does with a sidebar action chosen from a ref's menu.
pub(crate) use crate::sidebar::SidebarActionHandler;

/// Opens the pull request popover of a local branch at a window position.
pub(crate) type PrClickHandler = Rc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App)>;

/// What the history tells the shell outside its render and action callbacks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEvent {
    /// The commits of the rows on screen (with a small margin) changed after
    /// the range stopped changing; the shell asks for their checks.
    VisibleRowsChanged(Vec<Oid>),
}

/// The service "Create pull request…" names for a local branch, from the
/// shell: `(branch, HEAD, refs)`. The History hands over its own HEAD and refs
/// because it is being updated when it asks and cannot be read back.
pub(crate) type PrServiceHook =
    Rc<dyn Fn(&str, Option<&Head>, &[Ref], &App) -> Option<ServiceKind>>;
use crate::hosting_status::{HostingView, CI_VISIBLE_DEBOUNCE, CI_VISIBLE_MARGIN};
use crate::ref_menus::{self, RefMenuCtx, RefRowKind};
use crate::remote_accounts::RemoteTargets;
use crate::settings::{
    AUTHOR_WIDTH_DEFAULT, AUTHOR_WIDTH_MIN, DATE_WIDTH_DEFAULT, DATE_WIDTH_MIN,
    GRAPH_WIDTH_DEFAULT, HASH_WIDTH_DEFAULT, HASH_WIDTH_MIN,
};
use crate::sidebar::SidebarAction;
use crate::web_links::{self, HostLink};
use crate::workspace::Workspace;

mod columns;
mod render;
mod row_menu;

pub use columns::{build_badges, columns, fit_width, summary_width, BadgeSpec, Columns};
use columns::{clamp_graph_width, clamp_width, ResizeColumn, COL_GAP, PAD_LEFT, SIDE_MARGIN};
use row_menu::{badge_row, ref_menu_entries, RowMenu};

/// Rows are delivered to the UI in pages of this size.
const PAGE: usize = 2_000;

/// How long the field waits after the last keystroke before the search runs.
const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

/// Relative dates are recomputed at this interval while the view is open.
const CLOCK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// The starter file the empty history's "Add .gitignore" writes.
const STARTER_GITIGNORE: &str = "# OS and editor files
.DS_Store
Thumbs.db
*.swp
.idea/
.vscode/
";

actions!(
    gitwarp,
    [
        NextCommit,
        PrevCommit,
        PageDownCommits,
        PageUpCommits,
        CopyCommitHash,
        CreateBranchHere,
        OpenRowMenu
    ]
);

/// How many rows Page Down / Page Up move: one viewport of rows minus the one
/// the previous page already showed, at least a single row.
pub fn page_rows(viewport_height: f32, row_height: f32) -> usize {
    let rows = (viewport_height / row_height.max(1.)).floor();
    (rows as usize).saturating_sub(1).max(1)
}

/// Binds the list's extra keys in its own `history-list` context, so they
/// fire only while the list has the keyboard: typing `j` in the search field
/// still types `j`. Called once at startup.
pub(crate) fn bind_history_keys(cx: &mut App, settings: &crate::settings::Settings) {
    let key = |id: &str, default: &str| {
        settings
            .keybindings
            .get(id)
            .filter(|keys| !keys.is_empty())
            .cloned()
            .unwrap_or_else(|| default.to_owned())
    };
    cx.bind_keys([
        ui::actions::key_binding(cx, &key("next", "j"), NextCommit, Some("history-list")),
        ui::actions::key_binding(cx, &key("prev", "k"), PrevCommit, Some("history-list")),
        ui::actions::key_binding(cx, "pagedown", PageDownCommits, Some("history-list")),
        ui::actions::key_binding(cx, "pageup", PageUpCommits, Some("history-list")),
        ui::actions::key_binding(cx, "secondary-c", CopyCommitHash, Some("history-list")),
        ui::actions::key_binding(cx, "b", CreateBranchHere, Some("history-list")),
        // The keyboard route to the row's context menu (right-click has none).
        ui::actions::key_binding(cx, "menu", OpenRowMenu, Some("history-list")),
        ui::actions::key_binding(cx, "shift-f10", OpenRowMenu, Some("history-list")),
    ]);
}

type Page = Result<Vec<(CommitInfo, Row<Oid>)>, Failure>;

struct Item {
    commit: Arc<CommitInfo>,
    row: Rc<Row<Oid>>,
}

/// A commit the user asked the history to reveal that has not arrived yet.
///
/// Pages are scanned as they land, so the pending commit never costs a full
/// scan of the rows already loaded.
#[derive(Debug, Default)]
struct PendingReveal {
    oid: Option<Oid>,
}

impl PendingReveal {
    fn set(&mut self, oid: Oid) {
        self.oid = Some(oid);
    }

    fn clear(&mut self) {
        self.oid = None;
    }

    /// The commit still waiting to be revealed, for the tests.
    #[cfg(test)]
    fn oid(&self) -> Option<Oid> {
        self.oid
    }

    fn take(&mut self) -> Option<Oid> {
        self.oid.take()
    }

    /// Looks for the pending commit among the rows that just arrived
    /// (`items[start..]`). When it is there, clears the reveal and returns its
    /// row; the already loaded rows are never rescanned.
    fn check(&mut self, items: &[Item], start: usize) -> Option<usize> {
        let oid = self.oid?;
        let offset = items[start..]
            .iter()
            .position(|item| item.commit.id == oid)?;
        self.oid = None;
        Some(start + offset)
    }
}

/// The grip drag in flight: which column it resizes, where the pointer started
/// and the width it is resizing from. A click that never moved does not persist
/// anything.
struct GripDrag {
    column: ResizeColumn,
    start_x: f32,
    start_width: f32,
    pane_width: f32,
    dragging: bool,
}

/// The drag payload of the graph grip; `on_drag_move` only reacts to this type.
#[derive(Clone)]
struct GripDragPayload;

/// A kill handle for a git child that is started on a background thread:
/// Cancel can arrive before the child exists, and then the child must die as
/// soon as it is published instead of running to completion.
#[derive(Clone, Default)]
struct LateKiller(Arc<Mutex<LateKill>>);

#[derive(Default)]
struct LateKill {
    killer: Option<LogKiller>,
    cancelled: bool,
}

impl LateKiller {
    /// Publishes the handle of a just-started child.
    fn set(&self, killer: LogKiller) {
        let mut state = lock(&self.0);
        if state.cancelled {
            killer.kill();
        } else {
            state.killer = Some(killer);
        }
    }

    /// Kills the child now, or the next one published.
    fn kill(&self) {
        let mut state = lock(&self.0);
        state.cancelled = true;
        if let Some(killer) = state.killer.take() {
            killer.kill();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The History list narrowed to the commits authored on one local calendar
/// day (the activity strip's day filter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayFilter {
    /// Days since the Unix epoch of the local calendar date.
    pub day: i32,
    /// `Some(email)` keeps only that author (the strip's "Me").
    pub me: Option<String>,
}

#[derive(Debug)]
enum DayState {
    Loading,
    Ready,
    Failed(String),
}

/// The rows a [`DayFilter`] shows. They replace the live `items` for display,
/// selection and search while the filter is on; the streaming load keeps
/// filling `items` underneath, so clearing the filter is instant.
struct DayRows {
    filter: DayFilter,
    state: DayState,
    items: Vec<Item>,
    idle_lanes: IdleLanes,
    geometry: Rc<ColumnGeometry>,
    /// The one-off `git log` for the day; dropping it drops the answer.
    _task: Option<Task<()>>,
}

/// The most commits the branch filter lists for one branch.
const BRANCH_FILTER_LIMIT: usize = 50_000;

/// What [`HistoryView::set_branch_filter`] found for a branch.
struct BranchData {
    log: BranchLog,
    /// The main line's name, for the "Merged into {main}" button.
    main: Option<String>,
    rows: Vec<(CommitInfo, Row<Oid>)>,
}

/// The rows the History branch filter shows: the branch's own commits
/// (`git log --first-parent`), cut at the fork point. Like [`DayRows`] they
/// replace the live `items` for display, selection and search while the filter
/// is on.
struct BranchRows {
    branch: String,
    state: DayState,
    items: Vec<Item>,
    idle_lanes: IdleLanes,
    geometry: Rc<ColumnGeometry>,
    /// The fork-point commit: its row is dimmed and carries a "fork point" note.
    fork: Option<Oid>,
    /// Merge rows: the branch each one merged in (the "from {x}" chip).
    merged_from: HashMap<Oid, String>,
    /// The merge on main that brought the whole branch in, with main's name.
    merged_into: Option<(Oid, String)>,
    /// The one-off query; dropping it drops the answer.
    _task: Option<Task<()>>,
}

impl BranchRows {
    fn new(branch: String, state: DayState, collapse: bool, task: Option<Task<()>>) -> Self {
        Self {
            branch,
            state,
            items: Vec::new(),
            idle_lanes: IdleLanes::new(),
            geometry: Rc::new(IdleLanes::new().geometry(collapse)),
            fork: None,
            merged_from: HashMap::new(),
            merged_into: None,
            _task: task,
        }
    }
}

/// What the sidebar knows about the repository's refs.
#[derive(Debug, Default)]
enum RefsState {
    #[default]
    Loading,
    /// Shared, so opening a menu clones a pointer, not every ref.
    Loaded(Rc<[Ref]>),
    Failed,
}

pub struct HistoryView {
    /// The path the view was opened for; retried as-is.
    path: PathBuf,
    /// The resolved git, or why there is none. Retrying the resolution is the
    /// workspace's job; this is the handle for this repository.
    git: Result<Arc<Git>, Arc<Error>>,
    workspace: WeakEntity<Workspace>,
    /// What the shell does with a row action (branch/tag/reset dialogs).
    on_action: RefActionHandler,
    /// Whether a successful open bumps the repository in Recent. Off for the
    /// repositories of a project window, which Recent must not collect.
    record_recent: bool,
    /// What the shell does with a sidebar action chosen from a ref's menu
    /// (a branch submenu of the row menu, or a badge's menu); `None` until the
    /// shell installs it, and then those items do nothing.
    sidebar_action: Option<SidebarActionHandler>,
    /// The repository's remotes, for the "Open on <host>" menu items; set by
    /// the shell whenever it reloads them.
    remote_targets: Vec<RemoteTargets>,
    /// The operation the repository is stopped in, for the badge and row
    /// menus (Merge is disabled while there is one). The shell keeps it current.
    operation: Operation,
    /// The pull request badges and CI dots, pushed by the shell.
    hosting: Arc<HostingView>,
    /// What a click on a pull request badge does; installed by the shell.
    pr_click: Option<PrClickHandler>,
    /// Names the service "Create pull request…" opens for a branch.
    pr_service: Option<PrServiceHook>,
    /// The commits of the rows the virtualized list last rendered, plus a
    /// margin; the shell asks for their checks.
    visible_oids: Vec<Oid>,
    /// The set last reported to the shell, so a repeated range costs nothing.
    visible_reported: Vec<Oid>,
    /// Waits for the visible range to rest before reporting it.
    visible_debounce: Option<Task<()>>,
    /// Bumped whenever HEAD and the refs were read again, so the shell knows
    /// to look at its branch tracking once more.
    meta_version: u64,
    /// The repository root, once `Repo::open` succeeded.
    root: Option<PathBuf>,
    items: Vec<Item>,
    /// A reload is in flight and the rows still belong to the previous walk.
    /// The first page of the new walk replaces them.
    pending_rows: bool,
    /// Grows each time `items` are replaced: while it stays the same, rows
    /// are only appended.
    row_generation: u64,
    /// The commit the reload should select again, once its new row arrives.
    /// Only set when the rows were already shown and the user had a selection.
    pending_selection: Option<Oid>,
    max_lanes: usize,
    selected: Option<usize>,
    state: LoadState,
    /// Bumped for every load; results from an older load are dropped.
    generation: u64,
    /// Bumped for every HEAD/refs read; a stale answer never overwrites a
    /// newer one. Separate from `generation` because a refs-only refresh does
    /// not restart the history walk.
    meta_generation: u64,
    /// The running load. Dropping it cancels the page task and the git log.
    task: Option<Task<()>>,
    /// The `commit_count` probe that feeds the load bar; cancelled with the
    /// load.
    count_task: Option<Task<()>>,
    /// The running `git init`, kept so a cancel or a new load drops it (and
    /// the load generation guards its answer).
    init_task: Option<Task<()>>,
    /// Stops the running `git log` at once, without waiting for its next page.
    log_killer: LateKiller,
    /// The same for `rev-list --count`.
    count_killer: LateKiller,
    /// `None` until the background read finishes; `Err` leaves the toolbar
    /// showing the placeholder.
    head: Option<Result<Head, String>>,
    refs: RefsState,
    /// The ref badges of every commit, built when HEAD and the refs load.
    badges: HashMap<Oid, Vec<BadgeSpec>>,
    /// Measured badge widths, cached per label and kind so the per-frame work
    /// stays proportional to the visible rows.
    badge_widths: HashMap<(SharedString, RefKind, Option<SharedString>), Pixels>,
    /// The table layout for the pane's last measured width, so the virtualized
    /// rows paint with the same columns the header was built for.
    columns: Columns,
    /// The summary column's width for the current pane, used to fit badges.
    summary_width: f32,
    /// Notifies once a minute so relative dates stay fresh; dropped with the
    /// view.
    clock_task: Option<Task<()>>,
    /// The user's graph column width, kept live while its grip drags and
    /// persisted on drag end.
    graph_width: f32,
    /// The user's author, date and hash widths, handled like `graph_width`.
    author_width: f32,
    date_width: f32,
    hash_width: f32,
    /// Per-column statistics for the idle-lane collapse, fed every emitted row
    /// in order. Reset whenever the graph is rebuilt.
    idle_lanes: IdleLanes,
    /// The x positions the painter uses, recomputed when rows arrive or
    /// `collapse` changes — never per row per frame.
    geometry: Rc<ColumnGeometry>,
    /// Whether idle lanes fold into gap lanes, persisted in the settings.
    collapse: bool,
    /// The grip drag in flight, if any: the pointer x and width it started at.
    grip_drag: Option<GripDrag>,
    /// The row under the mouse. The canvas cannot see the CSS-like hover, so
    /// the painter takes the halo and merge-ring fill from this.
    hovered: Option<usize>,
    /// The list's focus handle: clicking a row focuses it, and only while it
    /// is focused do the list's keys and the keyboard ring apply.
    focus: FocusHandle,
    /// The virtualized list's scroll state, so a selection moved by the
    /// keyboard can be scrolled minimally into view.
    scroll: UniformListScrollHandle,
    /// Whether the user picked a row themselves. Until then the selection
    /// follows the HEAD row as it arrives instead of staying on row 0.
    user_selected: bool,
    /// A commit the sidebar asked to reveal that has not been loaded yet;
    /// checked against each arriving page.
    pending_reveal: PendingReveal,
    /// The one commit-graph writer of this view. Started only while nothing
    /// writes one and the repository has none, and never dropped by Retry or
    /// Cancel: it is useful work that finishes with the view.
    commit_graph_task: Option<Task<()>>,
    /// Whether that writer is still running, so a later load does not start a
    /// second one. The finished task stays in its slot (inert) until it is
    /// replaced.
    commit_graph_running: bool,
    /// The search field's current text. Applied after [`SEARCH_DEBOUNCE`].
    search_text: String,
    /// The query the matches belong to; `None` while the field is empty.
    search: Option<Query>,
    /// The matching rows of the applied query, sorted by row.
    search_matches: Vec<history_search::HistoryMatch>,
    /// How many rows the matches cover. Pages that arrive later are scanned
    /// from here, never rescanned from the top.
    search_scanned: usize,
    /// Whether a background scan is in flight; new pages wait for it.
    search_scanning: bool,
    /// Bumped on every query or load change; results of an older scan are
    /// dropped instead of appended to the wrong query.
    search_generation: u64,
    /// The pending debounce timer; dropping it cancels the wait.
    search_debounce: Option<Task<()>>,
    /// The running background scan.
    search_task: Option<Task<()>>,
    /// Whether the next finished scan should select the first match. Cleared
    /// once the selection jumped, or with the query.
    search_jump: bool,
    /// The active day filter, if any.
    day_rows: Option<DayRows>,
    /// Bumped on every filter change; an older answer is dropped.
    day_generation: u64,
    /// The active branch filter, if any. Exclusive with the day filter.
    branch_rows: Option<BranchRows>,
    /// Bumped on every branch filter change; an older answer is dropped.
    branch_generation: u64,
}

impl EventEmitter<HistoryEvent> for HistoryView {}

impl HistoryView {
    /// Starts in the loading state; opening the repository, reading HEAD, the
    /// refs and the history all run in the background and fill in the rows or
    /// the failure as they arrive. `git` is resolved once per process by the
    /// caller.
    pub fn open(
        path: PathBuf,
        git: Result<Arc<Git>, Arc<Error>>,
        workspace: WeakEntity<Workspace>,
        on_action: RefActionHandler,
        record_recent: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let (graph_width, author_width, date_width, hash_width, collapse) = cx
            .try_global::<crate::AppSettings>()
            .map(|state| {
                (
                    state.settings.graph_width,
                    state.settings.author_width,
                    state.settings.date_width,
                    state.settings.hash_width,
                    state.settings.collapse_idle_lanes,
                )
            })
            .unwrap_or((
                GRAPH_WIDTH_DEFAULT,
                AUTHOR_WIDTH_DEFAULT,
                DATE_WIDTH_DEFAULT,
                HASH_WIDTH_DEFAULT,
                false,
            ));
        let graph_width = clamp_graph_width(graph_width);
        let author_width = clamp_width(author_width, AUTHOR_WIDTH_MIN, AUTHOR_WIDTH_DEFAULT);
        let date_width = clamp_width(date_width, DATE_WIDTH_MIN, DATE_WIDTH_DEFAULT);
        let hash_width = clamp_width(hash_width, HASH_WIDTH_MIN, HASH_WIDTH_DEFAULT);
        // Replaced with the pane's real width in the first prepaint.
        let columns = columns(1200., graph_width, author_width, date_width, hash_width);
        let mut view = Self {
            path,
            git,
            workspace,
            on_action,
            record_recent,
            sidebar_action: None,
            remote_targets: Vec::new(),
            operation: Operation::None,
            hosting: Arc::default(),
            pr_click: None,
            pr_service: None,
            visible_oids: Vec::new(),
            visible_reported: Vec::new(),
            visible_debounce: None,
            meta_version: 0,
            root: None,
            items: Vec::new(),
            pending_rows: false,
            row_generation: 0,
            pending_selection: None,
            max_lanes: 1,
            selected: None,
            state: LoadState::Loading { total: None },
            generation: 0,
            meta_generation: 0,
            task: None,
            count_task: None,
            init_task: None,
            log_killer: LateKiller::default(),
            count_killer: LateKiller::default(),
            head: None,
            refs: RefsState::Loading,
            badges: HashMap::new(),
            badge_widths: HashMap::new(),
            columns,
            summary_width: summary_width(1200., columns),
            clock_task: None,
            graph_width,
            author_width,
            date_width,
            hash_width,
            idle_lanes: IdleLanes::new(),
            geometry: Rc::new(IdleLanes::new().geometry(collapse)),
            collapse,
            grip_drag: None,
            hovered: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            user_selected: false,
            pending_reveal: PendingReveal::default(),
            commit_graph_task: None,
            commit_graph_running: false,
            search_text: String::new(),
            search: None,
            search_matches: Vec::new(),
            search_scanned: 0,
            search_scanning: false,
            search_generation: 0,
            search_debounce: None,
            search_task: None,
            search_jump: false,
            day_rows: None,
            branch_rows: None,
            branch_generation: 0,
            day_generation: 0,
        };
        view.start(cx);
        // Relative dates are derived at render time from the clock, so the
        // rows only need a repaint; the task ends with the view.
        view.clock_task = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(CLOCK_INTERVAL).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                break;
            }
        }));
        view
    }

    /// Start a fresh load: a new task, a new generation and the loading state.
    fn start(&mut self, cx: &mut Context<Self>) {
        // Stopping the old tasks kills their git processes before new ones
        // start.
        self.stop_tasks();
        self.generation += 1;
        let generation = self.generation;
        // A fresh walk reads HEAD and the refs again: an older refs-only
        // refresh must not overwrite that answer.
        self.meta_generation = self.meta_generation.wrapping_add(1);
        self.state = LoadState::Loading { total: None };
        // The graph starts over with the load, so its geometry does too.
        self.idle_lanes = IdleLanes::new();
        self.refresh_geometry();

        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.state = LoadState::Failed(Failure::from_error(error));
                return;
            }
        };
        let path = self.path.clone();
        let record_recent = self.record_recent;
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = Self::run(git, path, generation, record_recent, &this, cx).await;
            this.update(cx, |view, cx| view.finish(generation, result, cx))
                .ok();
        }));
    }

    /// Drops the running tasks and kills the git children they started.
    fn stop_tasks(&mut self) {
        self.task = None;
        self.count_task = None;
        self.init_task = None;
        self.log_killer.kill();
        self.count_killer.kill();
        self.log_killer = LateKiller::default();
        self.count_killer = LateKiller::default();
    }

    /// Open the repository and stream its history into the view. A closed
    /// window just ends the task with `Ok`.
    async fn run(
        git: Arc<Git>,
        path: PathBuf,
        generation: u64,
        record_recent: bool,
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
    ) -> Result<(), Failure> {
        let executor = cx.background_executor().clone();
        let repo = executor
            .spawn(async move { Repo::open(git, &path) })
            .await
            .map_err(|e| Failure::from_error(&e))?;

        // The repository opened: remember it for the switcher, whatever the
        // history walk does next. The root is canonicalized (and the settings
        // saved) off the UI thread; the entry is stored as canonical, so later
        // touches compare as stored. A linked worktree is never recorded (and
        // does not bump its main repository): Recent lists repositories, and
        // worktrees are opened from their repository's Worktrees view.
        let root = repo.root().to_path_buf();
        let recent_root = root.clone();
        if record_recent {
            cx.spawn(async move |cx| {
                let (canonical, linked) = cx
                    .background_executor()
                    .spawn(async move {
                        let linked = git_core::is_linked_worktree(&recent_root);
                        (recent_root.canonicalize().unwrap_or(recent_root), linked)
                    })
                    .await;
                if linked {
                    return;
                }
                cx.update(|cx| {
                    crate::update_settings(cx, |settings| {
                        settings.touch_recent(canonical, unix_now());
                    });
                });
            })
            .detach();
        }

        // HEAD and the refs feed the toolbar and the sidebar; read them in the
        // background so the log is not held back.
        let meta_generation = this
            .update(cx, |view, _cx| view.next_meta_generation())
            .unwrap_or(0);
        let meta_repo = repo.clone();
        let meta_root = root.clone();
        let meta_this = this.clone();
        cx.spawn(async move |cx| {
            let (head, refs) = Self::read_meta(meta_repo, cx).await;
            meta_this
                .update(cx, |view, cx| {
                    view.set_meta(meta_generation, meta_root, head, refs, cx)
                })
                .ok();
        })
        .detach();

        // The count feeds the load bar's percentage; it runs beside the log so
        // the first page is not delayed. A failure only loses the percentage.
        // The view keeps the handle so cancelling the load kills the count.
        let counter = repo.clone();
        let count_this = this.clone();
        let count_task = cx.spawn(async move |cx| {
            let count = cx
                .background_executor()
                .spawn(async move { counter.commit_count_cancellable() })
                .await;
            let count = match count {
                Ok(count) => count,
                Err(e) => {
                    log::warn!("could not start counting the commits: {e}");
                    return;
                }
            };
            let killer = count.killer();
            count_this
                .update(cx, |view, _cx| {
                    // A newer load owns the slot now; this count is stale.
                    if view.generation == generation {
                        view.count_killer.set(killer);
                    } else {
                        killer.kill();
                    }
                })
                .ok();
            let result = cx
                .background_executor()
                .spawn(async move { count.wait() })
                .await;
            match result {
                Ok(total) => {
                    count_this
                        .update(cx, |view, cx| view.set_total(generation, total, cx))
                        .ok();
                }
                Err(e) => log::warn!("could not count the commits: {e}"),
            }
        });
        this.update(cx, |view, _cx| view.count_task = Some(count_task))
            .ok();

        // Without a commit-graph file the first screen waits for the whole
        // history walk. Write one for next time, in parallel with this load.
        // The view owns the one writer, so Retry or Cancel cannot start a
        // second copy of the same work.
        let writer = repo.clone();
        this.update(cx, |view, cx| view.start_commit_graph_writer(writer, cx))
            .ok();

        // Both the git process and the layout run off the UI thread; the
        // UI thread only appends finished pages and repaints.
        let stream = executor
            .spawn(async move { repo.log(&LogOptions::default()) })
            .await
            .map_err(|e| Failure::from_error(&e))?;
        let killer = stream.killer();
        this.update(cx, |view, _cx| {
            if view.generation == generation {
                view.log_killer.set(killer);
            } else {
                killer.kill();
            }
        })
        .ok();
        let mut state = Some((stream, GraphBuilder::new()));
        while let Some((stream, graph)) = state.take() {
            let (stream, graph, page) = executor
                .spawn(async move { next_page(stream, graph) })
                .await;
            let page = page?;
            if page.is_empty() {
                break;
            }
            if this.update(cx, |view, cx| view.append(page, cx)).is_err() {
                return Ok(()); // the window was closed: stop reading
            }
            state = Some((stream, graph));
        }
        Ok(())
    }

    /// Starts the view's one commit-graph writer when the repository has none
    /// and no writer of this view is running. The task is kept in the view and
    /// dropped with it; Retry and Cancel leave it alone.
    fn start_commit_graph_writer(&mut self, repo: Repo, cx: &mut Context<Self>) {
        if self.commit_graph_running || repo.has_commit_graph() {
            return;
        }
        self.commit_graph_running = true;
        self.commit_graph_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.write_commit_graph() })
                .await;
            if let Err(e) = result {
                log::warn!("could not write the commit-graph: {e}");
            }
            this.update(cx, |view, _cx| view.commit_graph_running = false)
                .ok();
        }));
    }

    fn append(&mut self, page: Vec<(CommitInfo, Row<Oid>)>, cx: &mut Context<Self>) {
        // A reload keeps the previous rows until the first page of the new
        // walk arrives, so the list does not flash empty.
        if self.pending_rows {
            self.items.clear();
            self.row_generation += 1;
            self.max_lanes = 1;
            self.idle_lanes = IdleLanes::new();
            self.pending_rows = false;
            // The old rows are gone; the selected commit is selected again by
            // oid once its new row arrives.
            if self.pending_selection.is_some() {
                self.selected = None;
            }
        }
        let start = self.items.len();
        for (commit, row) in page {
            self.max_lanes = self.max_lanes.max(row.width);
            self.idle_lanes.push(&row);
            self.items.push(Item {
                commit: Arc::new(commit),
                row: Rc::new(row),
            });
        }
        self.refresh_geometry();
        // A reload keeps the selection on the commit it was on, by oid: the
        // row number may have moved. Pages land in order, so a commit below
        // the first page is restored by a later append. Earlier rows were
        // searched when they arrived.
        if let Some(oid) = self.pending_selection {
            let found = self.items[start..]
                .iter()
                .position(|item| item.commit.id == oid);
            if let Some(offset) = found {
                self.selected = Some(start + offset);
                self.pending_selection = None;
            }
        }
        // The HEAD row may only arrive now; the initial selection follows it
        // until the user picks a row.
        self.settle_initial_selection(cx);
        // A page that arrives while a query is active is searched as it lands,
        // never by rescanning the rows already covered.
        self.scan_more(cx);
        // A sidebar reveal that was waiting for this page lands now, and only
        // the rows that just arrived are scanned for it.
        if let Some(index) = self
            .pending_reveal
            .check(&self.items, start)
            .filter(|_| self.day_rows.is_none() && self.branch_rows.is_none())
        {
            self.reveal_row(index, cx);
        }
        cx.notify();
    }

    /// Rebuild the painter's x snapshot. Called when rows were added or the
    /// collapse toggle changed, not while rendering.
    fn refresh_geometry(&mut self) {
        self.geometry = Rc::new(self.idle_lanes.geometry(self.collapse));
        if let Some(day) = &mut self.day_rows {
            day.geometry = Rc::new(day.idle_lanes.geometry(self.collapse));
        }
        if let Some(branch) = &mut self.branch_rows {
            branch.geometry = Rc::new(branch.idle_lanes.geometry(self.collapse));
        }
    }

    /// The rows on screen: the day or branch filter's while one is on, else
    /// the history.
    fn rows(&self) -> &[Item] {
        match (&self.day_rows, &self.branch_rows) {
            (Some(day), _) => &day.items,
            (None, Some(branch)) => &branch.items,
            (None, None) => &self.items,
        }
    }

    /// The graph geometry that belongs to [`Self::rows`].
    fn geometry(&self) -> &Rc<ColumnGeometry> {
        match (&self.day_rows, &self.branch_rows) {
            (Some(day), _) => &day.geometry,
            (None, Some(branch)) => &branch.geometry,
            (None, None) => &self.geometry,
        }
    }

    /// The active day filter.
    pub fn day_filter(&self) -> Option<&DayFilter> {
        self.day_rows.as_ref().map(|day| &day.filter)
    }

    /// How many commits the active filter found, once its query finished.
    pub fn day_filter_count(&self) -> Option<usize> {
        let day = self.day_rows.as_ref()?;
        matches!(day.state, DayState::Ready).then_some(day.items.len())
    }

    /// Turns the day filter on, changes it or (with `None`) clears it.
    ///
    /// The commits come from a one-off `git log` for that day instead of the
    /// loaded rows: the day may be older than what has streamed in, and the
    /// strip counts the same way (author date, local day, mailmapped email),
    /// so the list always matches the number the strip showed. The list code
    /// is untouched: it reads [`Self::rows`], which is either this day's rows
    /// or the history.
    pub fn set_day_filter(&mut self, filter: Option<DayFilter>, cx: &mut Context<Self>) {
        self.day_generation = self.day_generation.wrapping_add(1);
        let generation = self.day_generation;
        let Some(filter) = filter else {
            if self.day_rows.take().is_some() {
                self.reset_rows_view(cx);
            }
            return;
        };
        if self.day_rows.as_ref().map(|day| &day.filter) == Some(&filter) {
            return;
        }
        // The day and branch filters are exclusive: the new one replaces the
        // other.
        self.branch_generation = self.branch_generation.wrapping_add(1);
        self.branch_rows = None;
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.day_rows = Some(DayRows {
                    filter,
                    state: DayState::Failed(error.to_string()),
                    items: Vec::new(),
                    idle_lanes: IdleLanes::new(),
                    geometry: Rc::new(IdleLanes::new().geometry(self.collapse)),
                    _task: None,
                });
                self.reset_rows_view(cx);
                return;
            }
        };
        let path = self.path.clone();
        let (day, me) = (filter.day, filter.me.clone());
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &path).map_err(|e| e.to_string())?;
                    let commits = git_core::commits_on_day(&repo, day, me.as_deref())
                        .map_err(|e| e.to_string())?;
                    Ok(layout_day(commits))
                })
                .await;
            this.update(cx, |view, cx| view.finish_day_rows(generation, result, cx))
                .ok();
        });
        self.day_rows = Some(DayRows {
            filter,
            state: DayState::Loading,
            items: Vec::new(),
            idle_lanes: IdleLanes::new(),
            geometry: Rc::new(IdleLanes::new().geometry(self.collapse)),
            _task: Some(task),
        });
        self.reset_rows_view(cx);
    }

    /// The day query answered.
    fn finish_day_rows(
        &mut self,
        generation: u64,
        result: Result<Vec<(CommitInfo, Row<Oid>)>, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.day_generation {
            return;
        }
        let collapse = self.collapse;
        let Some(day) = &mut self.day_rows else {
            return;
        };
        match result {
            Ok(page) => {
                for (commit, row) in page {
                    day.idle_lanes.push(&row);
                    day.items.push(Item {
                        commit: Arc::new(commit),
                        row: Rc::new(row),
                    });
                }
                day.geometry = Rc::new(day.idle_lanes.geometry(collapse));
                day.state = DayState::Ready;
            }
            Err(message) => {
                log::warn!("could not list the commits of the day: {message}");
                day.state = DayState::Failed(message);
            }
        }
        self.reset_rows_view(cx);
    }

    /// The branch the History is narrowed to, if any.
    pub fn branch_filter(&self) -> Option<&str> {
        self.branch_rows.as_ref().map(|rows| rows.branch.as_str())
    }

    /// Turns the branch filter on ("Show all commits of {branch}"), changes it
    /// or (with `None`) clears it.
    ///
    /// The rows are the branch's own commits (`git log --first-parent`) down
    /// to its fork point, from a one-off query like the day filter's, laid out
    /// with the parents that are in the list only. Turning it on replaces the
    /// day filter, clears the search, and puts the selection on the first row
    /// at the top of the list.
    pub fn set_branch_filter(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        self.branch_generation = self.branch_generation.wrapping_add(1);
        let generation = self.branch_generation;
        let Some(branch) = branch else {
            if self.branch_rows.take().is_some() {
                self.reset_rows_view(cx);
            }
            return;
        };
        // The filters are exclusive, and the search belongs to the rows it ran
        // over (the shell empties the field when it sees the query is gone).
        self.day_generation = self.day_generation.wrapping_add(1);
        self.day_rows = None;
        self.clear_search(cx);
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.branch_rows = Some(BranchRows::new(
                    branch,
                    DayState::Failed(error.to_string()),
                    self.collapse,
                    None,
                ));
                self.reset_rows_view(cx);
                self.select_first_row(cx);
                return;
            }
        };
        let path = self.path.clone();
        let name = branch.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &path).map_err(|e| e.to_string())?;
                    let main = repo.main_line().map_err(|e| e.to_string())?;
                    let log = match repo.branch_log(&name, main.as_deref(), BRANCH_FILTER_LIMIT) {
                        Ok(log) => log,
                        // A branch that is gone (or not fetched yet) is the
                        // empty state, not an error.
                        Err(Error::Parse("branch not found")) => BranchLog {
                            commits: Vec::new(),
                            fork_point: None,
                            merged_into: None,
                            merged_from: HashMap::new(),
                        },
                        Err(error) => return Err(error.to_string()),
                    };
                    let rows = layout_branch(&log);
                    Ok(BranchData { log, main, rows })
                })
                .await;
            this.update(cx, |view, cx| {
                view.finish_branch_rows(generation, result, cx)
            })
            .ok();
        });
        self.branch_rows = Some(BranchRows::new(
            branch,
            DayState::Loading,
            self.collapse,
            Some(task),
        ));
        self.reset_rows_view(cx);
        self.select_first_row(cx);
    }

    /// The branch query answered.
    fn finish_branch_rows(
        &mut self,
        generation: u64,
        result: Result<BranchData, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.branch_generation {
            return;
        }
        let collapse = self.collapse;
        let Some(rows) = &mut self.branch_rows else {
            return;
        };
        match result {
            Ok(data) => {
                for (commit, row) in data.rows {
                    rows.idle_lanes.push(&row);
                    rows.items.push(Item {
                        commit: Arc::new(commit),
                        row: Rc::new(row),
                    });
                }
                rows.geometry = Rc::new(rows.idle_lanes.geometry(collapse));
                rows.fork = data.log.fork_point;
                rows.merged_from = data.log.merged_from;
                rows.merged_into = data.log.merged_into.zip(data.main);
                rows.state = DayState::Ready;
            }
            Err(message) => {
                log::warn!("could not list the commits of {}: {message}", rows.branch);
                rows.state = DayState::Failed(message);
            }
        }
        self.reset_rows_view(cx);
        self.select_first_row(cx);
    }

    /// Selects the first row (once there is one) as a user pick, so the
    /// selection does not follow HEAD inside a filtered list.
    fn select_first_row(&mut self, cx: &mut Context<Self>) {
        if !self.rows().is_empty() {
            self.select_row(0, cx);
        }
    }

    /// The rows on screen changed wholesale: back to the top, selection and
    /// search over the new rows.
    fn reset_rows_view(&mut self, cx: &mut Context<Self>) {
        self.selected = None;
        self.user_selected = false;
        self.hovered = None;
        self.scroll.0.borrow().base_handle.set_offset(Point {
            x: px(0.),
            y: px(0.),
        });
        self.restart_search(cx);
        self.settle_initial_selection(cx);
        cx.notify();
    }

    /// The row of the HEAD commit, once it is among the loaded rows.
    fn head_index(&self) -> Option<usize> {
        let head = self.head_oid()?;
        self.rows().iter().position(|item| item.commit.id == head)
    }

    /// The row a key press lands on when nothing is selected: the HEAD row
    /// when it is loaded, else row 0.
    fn initial_row(&self) -> Option<usize> {
        if self.rows().is_empty() {
            None
        } else {
            Some(self.head_index().unwrap_or(0))
        }
    }

    /// While the user has not picked a row, the selection follows the HEAD row
    /// as it arrives, else row 0. Selecting is not focusing: this never moves
    /// the keyboard focus or scrolls the list.
    fn settle_initial_selection(&mut self, cx: &mut Context<Self>) {
        if self.user_selected || self.rows().is_empty() {
            return;
        }
        let target = self.initial_row().unwrap_or(0);
        if self.selected != Some(target) {
            self.selected = Some(target);
            cx.notify();
        }
    }

    /// Selects `index` because the user picked it (a click, the row menu or a
    /// navigation key): a pending search jump and a pending sidebar reveal are
    /// cancelled, so a later page cannot yank the selection away.
    fn select_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.search_jump = false;
        self.pending_reveal.clear();
        self.select(index, cx);
    }

    /// Selects `index` because the search found it; the deferred jump stays
    /// armed until it lands. The search jump replaces any pending sidebar
    /// reveal.
    fn select_row_from_search(&mut self, index: usize, cx: &mut Context<Self>) {
        self.pending_reveal.clear();
        self.select(index, cx);
    }

    /// Selects `index`, scrolls it minimally into view and repaints. Any pick
    /// stops the initial selection from following the load.
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        // A pick, a search jump or a reveal is newer than the reload's kept
        // selection, so the reload must not put the old row back.
        self.pending_selection = None;
        if index >= self.rows().len() || self.selected == Some(index) {
            self.user_selected = true;
            return;
        }
        self.user_selected = true;
        self.selected = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The sidebar asked for `oid`: selects its row as a user pick and centres
    /// it in the list, without moving the keyboard focus (the sidebar keeps
    /// it). While the history is still streaming the commit may not have
    /// arrived yet; then it is remembered and applied when its page lands.
    pub fn reveal_commit(&mut self, oid: Oid, cx: &mut Context<Self>) {
        self.pending_reveal.clear();
        // The sidebar target may not be on the filtered day: show the whole
        // history again, then reveal it there.
        if (self.day_rows.is_some() || self.branch_rows.is_some())
            && !self.rows().iter().any(|item| item.commit.id == oid)
        {
            self.set_day_filter(None, cx);
            self.set_branch_filter(None, cx);
        }
        if let Some(index) = self.rows().iter().position(|item| item.commit.id == oid) {
            self.reveal_row(index, cx);
        } else if self.is_loading() {
            self.pending_reveal.set(oid);
        } else {
            // The load is over, so no later page will bring it.
            log::info!("the commit {oid} is not in the loaded history");
        }
    }

    /// Selects the revealed row and centres it in the list.
    fn reveal_row(&mut self, index: usize, cx: &mut Context<Self>) {
        self.select_row(index, cx);
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
        cx.notify();
    }

    /// ↓ / j and ↑ / k: one row, clamped at the ends. With nothing selected
    /// the first press selects the initial row instead of moving off it.
    fn step_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(current) = self.selected.or_else(|| self.initial_row()) else {
            return;
        };
        let next = if self.selected.is_none() {
            current
        } else {
            let last = self.rows().len().saturating_sub(1) as isize;
            (current as isize + delta).clamp(0, last) as usize
        };
        self.select_row(next, cx);
    }

    /// Home / End: the first or the last loaded row (`usize::MAX` for End).
    fn jump_selection(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(last) = self.rows().len().checked_sub(1) else {
            return;
        };
        self.select_row(index.min(last), cx);
    }

    /// PgDn / PgUp: one viewport of rows minus one, clamped.
    fn page_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(current) = self.selected.or_else(|| self.initial_row()) else {
            return;
        };
        if self.selected.is_none() {
            self.select_row(current, cx);
            return;
        }
        let delta = page_rows(self.viewport_height(), f32::from(cx.theme().row_height)) as isize;
        let delta = if down { delta } else { -delta };
        let last = self.rows().len().saturating_sub(1) as isize;
        let next = (current as isize + delta).clamp(0, last) as usize;
        self.select_row(next, cx);
    }

    /// The list's viewport height, from the last layout of the virtualized
    /// list; 0 before its first layout.
    fn viewport_height(&self) -> f32 {
        self.scroll
            .0
            .borrow()
            .last_item_size
            .map(|size| f32::from(size.item.height))
            .unwrap_or(0.)
    }

    /// `Ctrl+C` on the focused list: the selected commit's full 40-char hash
    /// on the clipboard.
    fn copy_selected_hash(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected.or_else(|| self.initial_row()) else {
            return;
        };
        self.select_row(index, cx);
        if let Some(item) = self.rows().get(index) {
            cx.write_to_clipboard(ClipboardItem::new_string(item.commit.id.to_string()));
        }
    }

    /// `B` on the focused list: "Create branch here…" on the selected commit,
    /// the same request the row menu makes.
    fn create_branch_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected.or_else(|| self.initial_row()) else {
            return;
        };
        self.select_row(index, cx);
        let Some(item) = self.rows().get(index) else {
            return;
        };
        let card = CommitCard::from_commit(&item.commit, self.refs().unwrap_or(&[]), self.head());
        // The shell's handler reads this view back for the dialog's context, so
        // it must run after the current update has finished.
        let on_action = self.on_action.clone();
        window.defer(cx, move |window, cx| {
            on_action(RefAction::CreateBranch(card), window, cx);
        });
    }

    /// Double-click: switch to the row's first local branch that is not HEAD,
    /// check out the row's first remote branch as a local tracking branch, or
    /// check the commit out detached when the row has no branch at all (only
    /// tags or a bare commit).
    fn checkout_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.rows().get(index) else {
            return;
        };
        let card = CommitCard::from_commit(&item.commit, self.refs().unwrap_or(&[]), self.head());
        let head_branch = match self.head() {
            Some(Head::Branch { name, .. }) => Some(name.as_str()),
            _ => None,
        };
        let branch = card.refs.iter().find(|reference| {
            reference.kind == CardRefKind::Local && Some(reference.name.as_str()) != head_branch
        });
        let action = match branch {
            Some(reference) => RefAction::CheckoutBranch(reference.name.clone()),
            None if head_branch.is_some()
                && card
                    .refs
                    .iter()
                    .any(|reference| reference.kind == CardRefKind::Local) =>
            {
                // The row's only local branch is the one already checked out.
                return;
            }
            None => {
                // No local branch: a remote branch is downloaded locally
                // through the sidebar's remote-checkout path, not detached.
                let remote = self
                    .refs()
                    .unwrap_or(&[])
                    .iter()
                    .find(|reference| {
                        reference.kind == git_core::RefKind::RemoteBranch
                            && reference.target == card.oid
                            && !reference.name.ends_with("/HEAD")
                    })
                    .map(|reference| reference.name.clone());
                if let (Some(remote), Some(handler)) = (remote, self.sidebar_action.clone()) {
                    window.defer(cx, move |window, cx| {
                        handler(SidebarAction::CheckoutRemoteBranch(remote), window, cx);
                    });
                    return;
                }
                RefAction::CheckoutCommit(card)
            }
        };
        // Deferred: the handler reads this view (the checkout confirmation
        // checks HEAD), and this runs inside its update, so a direct call panics.
        let on_action = self.on_action.clone();
        window.defer(cx, move |window, cx| on_action(action, window, cx));
    }

    /// Installs what the shell does with a sidebar action chosen from a ref's
    /// menu, so the row menu's "Branch" view and the badge menus work.
    pub(crate) fn set_sidebar_action_handler(&mut self, handler: SidebarActionHandler) {
        self.sidebar_action = Some(handler);
    }

    /// Installs what a click on a pull request badge does.
    pub(crate) fn set_pr_click_handler(&mut self, handler: PrClickHandler) {
        self.pr_click = Some(handler);
    }

    /// Starts the short wait that lets a fast scroll pass before its rows are
    /// reported. A wait already running picks up the latest range.
    fn schedule_visible_rows(&mut self, cx: &mut Context<Self>) {
        if self.visible_debounce.is_some() {
            return;
        }
        self.visible_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CI_VISIBLE_DEBOUNCE).await;
            this.update(cx, |view, cx| view.report_visible_rows(cx))
                .ok();
        }));
    }

    /// Tells the shell the current visible set unless it is the one it has.
    /// An event, not a callback: the shell reads this view from its handler,
    /// which is only safe once this update has finished.
    fn report_visible_rows(&mut self, cx: &mut Context<Self>) {
        self.visible_debounce = None;
        if self.visible_oids == self.visible_reported {
            return;
        }
        self.visible_reported = self.visible_oids.clone();
        cx.emit(HistoryEvent::VisibleRowsChanged(
            self.visible_reported.clone(),
        ));
    }

    /// The commits of the rows in `range`, plus [`CI_VISIBLE_MARGIN`] rows on
    /// each side, in row order.
    fn visible_commits(&self, items: &[Item], range: std::ops::Range<usize>) -> Vec<Oid> {
        let start = range.start.saturating_sub(CI_VISIBLE_MARGIN);
        let end = range.end.saturating_add(CI_VISIBLE_MARGIN).min(items.len());
        items[start.min(end)..end]
            .iter()
            .map(|item| item.commit.id)
            .collect()
    }

    /// Replaces the pull request badges and CI dots the rows draw.
    pub(crate) fn set_hosting(&mut self, hosting: Arc<HostingView>, cx: &mut Context<Self>) {
        self.hosting = hosting;
        cx.notify();
    }

    /// How many commits are loaded.
    pub(crate) fn loaded_len(&self) -> usize {
        self.items.len()
    }

    /// Which set of rows is loaded; see `row_generation`.
    pub(crate) fn row_generation(&self) -> u64 {
        self.row_generation
    }

    /// The loaded commits from row `start` on, in walk order, each as its id
    /// and parents. The day and branch filter rows are not part of them.
    pub(crate) fn commits_from(&self, start: usize) -> impl Iterator<Item = (Oid, &[Oid])> {
        self.items
            .get(start..)
            .unwrap_or_default()
            .iter()
            .map(|item| (item.commit.id, item.commit.parents.as_slice()))
    }

    /// How many times HEAD and the refs have been (re)read.
    pub(crate) fn meta_version(&self) -> u64 {
        self.meta_version
    }

    /// Tells the History which remotes the repository has, so its menus can
    /// offer "Open on <host>".
    pub(crate) fn set_remote_targets(&mut self, targets: Vec<RemoteTargets>) {
        self.remote_targets = targets;
    }

    /// Tells the History which operation the repository is stopped in.
    pub(crate) fn set_operation(&mut self, operation: Operation) {
        self.operation = operation;
    }

    /// The hosts the repository's remotes point at, the current branch's
    /// upstream first. Pure: reads the configured accounts, nothing else.
    fn host_links(&self, cx: &App) -> Vec<HostLink> {
        if self.remote_targets.is_empty() {
            return Vec::new();
        }
        let accounts = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.accounts.clone())
            .unwrap_or_default();
        let preferred = web_links::upstream_remote(
            self.head(),
            self.refs().unwrap_or(&[]),
            &self.remote_targets,
        );
        web_links::host_links(
            &crate::remote_accounts::account_refs(&accounts),
            &self.remote_targets,
            preferred.as_deref(),
        )
    }

    /// Right-clicking a row selects it and opens the row menu at the pointer.
    /// `from_keyboard` (Shift+F10, the Menu key) highlights the first item.
    fn open_row_menu(
        &mut self,
        index: usize,
        position: Point<Pixels>,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.rows().get(index) else {
            return;
        };
        let commit = item.commit.id;
        let refs = self.refs().unwrap_or(&[]);
        let card = CommitCard::from_commit(&item.commit, refs, self.head());
        let ctx = self.ref_menu_ctx(cx);
        let rows = ref_menus::commit_ref_rows(commit, self.head(), refs, &self.remote_targets);
        let pr_kinds = rows
            .iter()
            .filter(|row| matches!(row.kind, RefRowKind::Local { .. }))
            .filter_map(|row| Some((row.name.clone(), self.pr_kind(&row.name, cx)?)))
            .collect();
        let menu = RowMenu {
            hash: commit.to_string(),
            open_links: ctx.links.clone(),
            summary: item.commit.summary.clone(),
            author: format!("{} <{}>", item.commit.author_name, item.commit.author_email),
            card,
            reset_branch: match self.head() {
                Some(Head::Branch { name, .. }) => name.clone(),
                _ => "HEAD".to_owned(),
            },
            rows,
            ctx: Rc::new(ctx),
            pr_kinds: Rc::new(pr_kinds),
            on_action: self.on_action.clone(),
            on_sidebar: self.sidebar_action.clone(),
        };
        let entries = Rc::new(menu).entries();
        if from_keyboard {
            menu::open_context_menu_from_keyboard(position, entries, window, cx);
        } else {
            menu::open_context_menu(position, entries, window, cx);
        }
    }

    /// Shift+F10 / the Menu key: the row menu of the selected row, anchored
    /// below it, left of the summary cell. Rows have a fixed height, so the
    /// anchor comes from the list's bounds and scroll offset, not from where
    /// the row was painted. A row off screen is scrolled to the nearest edge
    /// first (applied at the next paint) and the menu anchors where it lands.
    fn open_selected_row_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let row_height = cx.theme().row_height;
        let (bounds, offset) = {
            let scroll = self.scroll.0.borrow();
            (scroll.base_handle.bounds(), scroll.base_handle.offset())
        };
        let top = bounds.top() + row_height * index as f32 + offset.y;
        let lowest = (bounds.bottom() - row_height).max(bounds.top());
        let top_on_screen = top.clamp(bounds.top(), lowest);
        if top_on_screen != top {
            self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            cx.notify();
        }
        let left = bounds.left() + px(SIDE_MARGIN + PAD_LEFT + self.columns.graph + COL_GAP);
        let position = point(left, top_on_screen + row_height);
        self.open_row_menu(index, position, true, window, cx);
    }

    /// Installs how the shell finds the service "Create pull request…" names
    /// for a branch.
    pub(crate) fn set_pr_service(&mut self, hook: PrServiceHook) {
        self.pr_service = Some(hook);
    }

    /// The service "Create pull request…" names for the local branch
    /// `branch`; `None` without a remote that can take one.
    fn pr_kind(&self, branch: &str, cx: &App) -> Option<ServiceKind> {
        let hook = self.pr_service.as_ref()?;
        hook(branch, self.head(), self.refs().unwrap_or(&[]), cx)
    }

    /// What the ref menus are built from: a snapshot of HEAD and the refs, the
    /// hosts, the stopped operation and the active branch filter.
    fn ref_menu_ctx(&self, cx: &App) -> RefMenuCtx {
        RefMenuCtx {
            head: self.head().cloned(),
            refs: self.shared_refs(),
            links: self.host_links(cx),
            targets: self.remote_targets.clone(),
            operation: self.operation,
            filter: self.branch_filter().map(str::to_owned),
        }
    }

    /// Right-clicking a branch, tag or remote badge opens that ref's own
    /// menu in place of the row menu, with no ref-row level. A merged
    /// local/remote badge lists both refs' sections.
    fn open_badge_menu(
        &mut self,
        spec: &BadgeSpec,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = badge_row(spec) else {
            return;
        };
        let ctx = self.ref_menu_ctx(cx);
        let entries = ref_menu_entries(
            ref_menus::badge_sections(&ctx, &row, self.pr_kind(&row.name, cx)),
            self.sidebar_action.clone(),
        );
        menu::open_context_menu(position, entries, window, cx);
    }

    /// The commit card a dialog shows for `oid`; a commit outside the loaded
    /// page still gets its hash.
    pub fn card_for(&self, oid: Oid) -> CommitCard {
        self.items
            .iter()
            .find(|item| item.commit.id == oid)
            .map(|item| {
                CommitCard::from_commit(&item.commit, self.refs().unwrap_or(&[]), self.head())
            })
            .unwrap_or_else(|| CommitCard::bare(oid))
    }

    /// Whether idle lanes fold into gap lanes.
    pub(crate) fn idle_lanes_collapsed(&self) -> bool {
        self.collapse
    }

    /// Every loaded commit, newest first, for the palette's Commits group.
    /// The whole history, whatever the day filter shows.
    pub(crate) fn loaded_commits(&self) -> Vec<Arc<CommitInfo>> {
        self.items.iter().map(|item| item.commit.clone()).collect()
    }

    /// Sets the idle-lane collapse, recomputes the geometry and persists it.
    pub(crate) fn set_collapse(&mut self, collapse: bool, cx: &mut Context<Self>) {
        if self.collapse == collapse {
            return;
        }
        self.collapse = collapse;
        self.refresh_geometry();
        crate::update_settings(cx, move |settings| {
            settings.collapse_idle_lanes = collapse;
        });
        cx.notify();
    }

    /// Fits the graph column to the current geometry and persists the width.
    /// Used by the grip's double-click, the "+N" pill and the context menu.
    pub(crate) fn fit_graph(&mut self, cx: &mut Context<Self>) {
        let width = fit_width(content_width(self.geometry()));
        self.graph_width = width;
        crate::update_settings(cx, move |settings| settings.graph_width = width);
        cx.notify();
    }

    /// The current width of a resizable column.
    fn column_width(&self, column: ResizeColumn) -> f32 {
        match column {
            ResizeColumn::Graph => self.graph_width,
            ResizeColumn::Author => self.author_width,
            ResizeColumn::Date => self.date_width,
            ResizeColumn::Hash => self.hash_width,
        }
    }

    /// Sets a resizable column's live width without persisting it; the grip
    /// drag persists on release.
    fn set_column_width(&mut self, column: ResizeColumn, width: f32) {
        match column {
            ResizeColumn::Graph => self.graph_width = width,
            ResizeColumn::Author => self.author_width = width,
            ResizeColumn::Date => self.date_width = width,
            ResizeColumn::Hash => self.hash_width = width,
        }
    }

    /// Persists one column's width in the settings.
    fn persist_column_width(&mut self, column: ResizeColumn, width: f32, cx: &mut Context<Self>) {
        crate::update_settings(cx, move |settings| match column {
            ResizeColumn::Graph => settings.graph_width = width,
            ResizeColumn::Author => settings.author_width = width,
            ResizeColumn::Date => settings.date_width = width,
            ResizeColumn::Hash => settings.hash_width = width,
        });
    }

    /// Restores a column's default width on a grip double-click. The graph
    /// keeps its own content-fitting behaviour.
    fn reset_column_width(&mut self, column: ResizeColumn, cx: &mut Context<Self>) {
        if column == ResizeColumn::Graph {
            self.fit_graph(cx);
            return;
        }
        let width = column.default_width();
        self.set_column_width(column, width);
        self.persist_column_width(column, width, cx);
        cx.notify();
    }

    /// Ends a grip drag: only a drag that actually moved is persisted, so a
    /// plain click on the grip does not write the settings.
    fn finish_grip_drag(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.grip_drag.take() else {
            return;
        };
        if !drag.dragging {
            return;
        }
        let width = self.column_width(drag.column);
        self.persist_column_width(drag.column, width, cx);
        cx.notify();
    }

    /// Opens the graph header's context menu at the pointer.
    fn open_graph_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let toggle = view.clone();
        let fit = view;
        let checked = self.collapse;
        let entries = vec![
            MenuEntry::Item(
                MenuItem::new(ui::t!("history.graph_menu.collapse_idle"))
                    // The kit menu has no checked state: the icon says it.
                    .icon(if checked {
                        IconName::Check
                    } else {
                        IconName::Lanes
                    })
                    .action(move |_, cx| {
                        toggle
                            .update(cx, |view, cx| view.set_collapse(!view.collapse, cx))
                            .ok();
                    }),
            ),
            MenuEntry::Item(
                MenuItem::new(ui::t!("history.graph_menu.fit"))
                    .icon(IconName::Split)
                    .action(move |_, cx| {
                        fit.update(cx, |view, cx| view.fit_graph(cx)).ok();
                    }),
            ),
        ];
        menu::open_context_menu(position, entries, window, cx);
    }

    /// The commit count arrived; only the current load may set it.
    fn set_total(&mut self, generation: u64, total: u64, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        if let LoadState::Loading { total: slot } = &mut self.state {
            *slot = Some(total);
            cx.notify();
        }
    }

    /// Reads HEAD and the refs off the UI thread: the first load and the
    /// refs-only refresh must read them the same way.
    async fn read_meta(
        repo: Repo,
        cx: &mut AsyncApp,
    ) -> (Result<Head, Error>, Result<Vec<Ref>, Error>) {
        cx.background_executor()
            .spawn(async move { (repo.head(), repo.refs()) })
            .await
    }

    /// Bumps and returns the HEAD/refs read generation.
    fn next_meta_generation(&mut self) -> u64 {
        self.meta_generation = self.meta_generation.wrapping_add(1);
        self.meta_generation
    }

    fn set_meta(
        &mut self,
        generation: u64,
        root: PathBuf,
        head: Result<Head, Error>,
        refs: Result<Vec<Ref>, Error>,
        cx: &mut Context<Self>,
    ) {
        if !self.apply_meta(generation, root, head, refs) {
            return;
        }
        // HEAD may have arrived after the first rows: the initial selection
        // can now move to its row.
        self.settle_initial_selection(cx);
        cx.notify();
    }

    /// Stores a HEAD/refs answer and rebuilds the badges. Returns whether the
    /// answer was still current.
    fn apply_meta(
        &mut self,
        generation: u64,
        root: PathBuf,
        head: Result<Head, Error>,
        refs: Result<Vec<Ref>, Error>,
    ) -> bool {
        if generation != self.meta_generation {
            return false;
        }
        self.root = Some(root);
        match head {
            Ok(head) => self.head = Some(Ok(head)),
            Err(e) => {
                log::warn!("could not read HEAD: {e}");
                self.head = Some(Err(e.to_string()));
            }
        }
        self.refs = match refs {
            Ok(refs) => RefsState::Loaded(refs.into()),
            Err(e) => {
                log::warn!("could not read the refs: {e}");
                RefsState::Failed
            }
        };
        // The per-commit badges are derived once here, never while painting.
        let head = self.head.as_ref().and_then(|head| head.as_ref().ok());
        let refs = match &self.refs {
            RefsState::Loaded(refs) => &refs[..],
            RefsState::Loading | RefsState::Failed => &[],
        };
        self.badges = build_badges(head, refs);
        self.meta_version = self.meta_version.wrapping_add(1);
        true
    }

    /// Re-reads HEAD and the refs without touching the rows, the selection,
    /// the scroll offset, the hover or the search. A checkout moves HEAD and a
    /// branch ref but cannot change the set of commits reachable from `--all`,
    /// so the walking load is left alone; only the badges and the HEAD ring
    /// change.
    pub(crate) fn refresh_refs(&mut self, cx: &mut Context<Self>) {
        let Ok(git) = self.git.clone() else {
            return;
        };
        // The old refs stay on screen while the read runs: no Loading flash.
        let generation = self.next_meta_generation();
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &path)?;
                    let root = repo.root().to_path_buf();
                    Ok::<_, Error>((root, repo))
                })
                .await;
            let (root, repo) = match result {
                Ok(opened) => opened,
                Err(error) => {
                    log::warn!("could not read HEAD and the refs: {error}");
                    return;
                }
            };
            let (head, refs) = Self::read_meta(repo, cx).await;
            this.update(cx, |view, cx| {
                view.refresh_meta(generation, root, head, refs, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Applies a [`Self::refresh_refs`] answer: the badges, HEAD and meta
    /// version, and nothing the list draws.
    fn refresh_meta(
        &mut self,
        generation: u64,
        root: PathBuf,
        head: Result<Head, Error>,
        refs: Result<Vec<Ref>, Error>,
        cx: &mut Context<Self>,
    ) {
        if self.apply_meta(generation, root, head, refs) {
            cx.notify();
        }
    }

    /// The search field's text changed. The actual search waits for the
    /// debounce; an empty query clears the matches at once.
    pub fn set_search_query(&mut self, text: String, cx: &mut Context<Self>) {
        if self.search_text == text {
            return;
        }
        self.search_text = text;
        // Dropping the old timer and the old scan cancels both.
        self.search_debounce = None;
        self.search_task = None;
        self.search_scanning = false;
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        if Query::parse(&self.search_text).is_none() {
            self.search = None;
            self.search_matches.clear();
            self.search_scanned = 0;
            self.search_jump = false;
            cx.notify();
            return;
        }
        self.search_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            this.update(cx, |view, cx| {
                if view.search_generation == generation {
                    view.apply_search(cx);
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// The query the search field last reported.
    pub fn search_query(&self) -> &str {
        &self.search_text
    }

    /// Esc: no query, no matches, and the next query starts a fresh scan.
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.search_text.clear();
        self.search = None;
        self.search_matches.clear();
        self.search_scanned = 0;
        self.search_scanning = false;
        self.search_jump = false;
        self.search_debounce = None;
        self.search_task = None;
        self.search_generation = self.search_generation.wrapping_add(1);
        cx.notify();
    }

    /// What the search field's trailing text says: the position of the
    /// selected match and the total, "No matches", or `None` for an empty
    /// field (the hint comes back then).
    pub fn search_status(&self) -> Option<SharedString> {
        self.search.as_ref()?;
        // While rows are still arriving or unscanned, the count is a lower
        // bound: "No matches" would be a lie about a scan that is not done.
        let pending =
            self.is_loading() || self.search_scanning || self.search_scanned < self.rows().len();
        if self.search_matches.is_empty() {
            return Some(if pending {
                "– / 0+".into()
            } else {
                ui::t!("history.search.no_matches")
            });
        }
        let total = self.search_matches.len();
        let suffix = if pending { "+" } else { "" };
        let position = self
            .selected
            .and_then(|row| history_search::position_of(&self.search_matches, row))
            .map(|position| (position + 1).to_string())
            .unwrap_or_else(|| "–".to_owned());
        Some(format!("{position} / {total}{suffix}").into())
    }

    /// The history list's focus handle, so Esc and ↓ in the search field can
    /// hand the keyboard back without moving the selection.
    pub fn list_focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The selected row, for the search's gpui test in the repository shell.
    #[cfg(test)]
    pub(crate) fn selected_row(&self) -> Option<usize> {
        self.selected
    }

    /// The selected commit, for the shell's checkout test.
    #[cfg(test)]
    pub(crate) fn selected_oid(&self) -> Option<Oid> {
        self.selected
            .and_then(|index| self.rows().get(index))
            .map(|item| item.commit.id)
    }

    /// The load generation, for the shell's checkout test: an unchanged value
    /// proves the log was not walked again.
    #[cfg(test)]
    pub(crate) fn load_generation(&self) -> u64 {
        self.generation
    }

    /// The HEAD badge's label on `oid`, for the shell's checkout test.
    #[cfg(test)]
    pub(crate) fn head_badge(&self, oid: Oid) -> Option<&str> {
        self.badges
            .get(&oid)?
            .iter()
            .find(|badge| badge.kind == RefKind::Head)
            .map(|badge| badge.label.as_ref())
    }

    /// Enter / F3 (next) and Shift+Enter / Shift+F3 (previous), both wrapping.
    pub fn search_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        // The timer handle stays in its slot after it fires, so compare the
        // field with the applied query instead: different text means the
        // debounce has not searched it yet, and Enter must apply it now rather
        // than step over the previous query's matches.
        if Query::parse(&self.search_text) != self.search {
            self.search_debounce = None;
            self.apply_search(cx);
        }
        let Some(position) = history_search::step(&self.search_matches, self.selected, forward)
        else {
            return;
        };
        let row = self.search_matches[position].row;
        self.select_row_from_search(row, cx);
    }

    /// The debounce elapsed: parse the field's text and start the scan.
    fn apply_search(&mut self, cx: &mut Context<Self>) {
        let Some(query) = Query::parse(&self.search_text) else {
            return;
        };
        self.search = Some(query);
        self.search_matches.clear();
        self.search_scanned = 0;
        self.search_scanning = false;
        self.search_task = None;
        // The first finished scan jumps to the first match at or after the
        // selection, even when the match only arrives with a later page.
        self.search_jump = true;
        self.scan_more(cx);
        cx.notify();
    }

    /// Scan the rows that were not searched yet. The snapshot shares the
    /// commits with the view (`Arc`), and the match runs on the background
    /// executor: even a 100k-row history never blocks a frame.
    fn scan_more(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.search.clone() else {
            return;
        };
        if self.search_scanning || self.search_scanned >= self.rows().len() {
            return;
        }
        let start = self.search_scanned;
        let end = self.rows().len();
        let rows: Vec<Arc<CommitInfo>> = self.rows()[start..end]
            .iter()
            .map(|item| item.commit.clone())
            .collect();
        let generation = self.search_generation;
        let executor = cx.background_executor().clone();
        self.search_scanning = true;
        self.search_task = Some(cx.spawn(async move |this, cx| {
            let found = executor
                .spawn(async move {
                    history_search::search(
                        &query,
                        rows.iter()
                            .enumerate()
                            .map(|(offset, commit)| (start + offset, &**commit)),
                    )
                })
                .await;
            this.update(cx, |view, cx| view.finish_scan(generation, end, found, cx))
                .ok();
        }));
    }

    /// A background scan finished: keep its matches when it still belongs to
    /// the current query, then either jump or search the rows that arrived
    /// while it ran.
    fn finish_scan(
        &mut self,
        generation: u64,
        end: usize,
        found: Vec<history_search::HistoryMatch>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.search_generation {
            return;
        }
        self.search_scanning = false;
        self.search_matches.extend(found);
        self.search_scanned = end;
        if self.search_jump {
            if let Some(position) = history_search::first_from(&self.search_matches, self.selected)
            {
                self.search_jump = false;
                let row = self.search_matches[position].row;
                self.select_row_from_search(row, cx);
            }
        }
        self.scan_more(cx);
        cx.notify();
    }

    /// A new load replaces the rows: keep the query and search the new rows
    /// from the top.
    fn restart_search(&mut self, cx: &mut Context<Self>) {
        // The field may show text typed since the last debounce fired; apply it
        // here, or cancelling the timer would silently drop the new query.
        self.search_debounce = None;
        self.search = Query::parse(&self.search_text);
        self.search_matches.clear();
        self.search_scanned = 0;
        self.search_scanning = false;
        self.search_task = None;
        self.search_jump = self.search.is_some();
        self.search_generation = self.search_generation.wrapping_add(1);
        self.scan_more(cx);
    }

    fn finish(&mut self, generation: u64, result: Result<(), Failure>, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        self.state = match result {
            Ok(()) => LoadState::Loaded,
            Err(failure) => LoadState::Failed(failure),
        };
        // No later page can bring a commit the load did not deliver.
        if let Some(oid) = self.pending_reveal.take() {
            log::info!("the commit {oid} is not in the loaded history");
        }
        // A selection kept across the reload whose commit is gone falls back
        // to the top and the HEAD (or first) row, as a fresh load would.
        if self.pending_selection.take().is_some() {
            self.selected = None;
            self.user_selected = false;
            self.scroll.0.borrow().base_handle.set_offset(Point {
                x: px(0.),
                y: px(0.),
            });
            self.settle_initial_selection(cx);
        }
        cx.notify();
    }

    /// Stop the load; the rows that arrived stay on screen.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.is_loading() {
            return;
        }
        self.stop_tasks();
        // A late answer from the cancelled task (or a running `git init`)
        // must not touch the view any more.
        self.generation += 1;
        self.state = LoadState::Cancelled;
        // The rows of the abandoned walk may not contain the kept commit.
        if self.pending_selection.take().is_some() {
            self.user_selected = false;
            self.settle_initial_selection(cx);
        }
        cx.notify();
    }

    /// Reloads the history from scratch, e.g. after a commit moved HEAD.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.retry(cx);
    }

    /// Start over: load again, keeping the rows until the first new page lands.
    fn retry(&mut self, cx: &mut Context<Self>) {
        // Rows that are already shown keep their selection and scroll offset
        // when the selected commit survives the walk (the commit count is
        // usually unchanged on a reload). The very first load and an empty
        // list start at the top again.
        let restoring = !self.items.is_empty()
            && self.day_rows.is_none()
            && self.branch_rows.is_none()
            && self.selected.is_some();
        self.pending_selection = if restoring {
            self.selected
                .and_then(|index| self.items.get(index))
                .map(|item| item.commit.id)
        } else {
            None
        };
        self.pending_rows = !self.items.is_empty();
        if self.pending_selection.is_none() {
            self.selected = None;
            self.user_selected = false;
            // The new load starts at the top, so the HEAD selection that
            // settles later is visible instead of being left below the old
            // scroll offset.
            self.scroll.0.borrow().base_handle.set_offset(Point {
                x: px(0.),
                y: px(0.),
            });
        }
        self.hovered = None;
        // The query stays in the field; its matches belong to the old rows.
        self.restart_search(cx);
        self.start(cx);
        // The day's commits may have changed too (a new commit today).
        if let Some(filter) = self.day_rows.take().map(|day| day.filter) {
            self.set_day_filter(Some(filter), cx);
        }
        // So may the branch's.
        if let Some(branch) = self.branch_rows.take().map(|rows| rows.branch) {
            self.set_branch_filter(Some(branch), cx);
        }
        cx.notify();
    }

    /// `git init` the folder, then load the new repository.
    fn init_repository(&mut self, cx: &mut Context<Self>) {
        let Ok(git) = self.git.clone() else {
            return;
        };
        let path = self.path.clone();
        self.stop_tasks();
        self.generation += 1;
        let generation = self.generation;
        self.state = LoadState::Loading { total: None };
        self.init_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { Repo::init(git, &path) })
                .await;
            this.update(cx, |view, cx| {
                // A cancel or a newer load wins over this answer.
                if view.generation != generation {
                    return;
                }
                match result {
                    Ok(_) => view.retry(cx),
                    Err(error) => {
                        view.state = LoadState::Failed(Failure::from_error(&error));
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// The repository root, once `Repo::open` succeeded.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// HEAD, once the background read finished and succeeded.
    pub fn head(&self) -> Option<&Head> {
        self.head.as_ref().and_then(|head| head.as_ref().ok())
    }

    /// The commit HEAD points at, for the graph's HEAD ring. Detached HEAD has
    /// a ring too; a branch whose target could not be read does not.
    fn head_oid(&self) -> Option<Oid> {
        match self.head.as_ref()?.as_ref().ok()? {
            Head::Branch { target, .. } => *target,
            Head::Detached(oid) => Some(*oid),
        }
    }

    /// The refs, once loaded; `None` while loading or after a failure.
    pub fn refs(&self) -> Option<&[Ref]> {
        match &self.refs {
            RefsState::Loaded(refs) => Some(refs),
            RefsState::Loading | RefsState::Failed => None,
        }
    }

    /// [`Self::refs`] as a shared pointer (empty while unloaded).
    fn shared_refs(&self) -> Rc<[Ref]> {
        match &self.refs {
            RefsState::Loaded(refs) => refs.clone(),
            RefsState::Loading | RefsState::Failed => Rc::from(Vec::new()),
        }
    }

    /// What the centre pane is showing, for the status bar.
    pub fn state(&self) -> &LoadState {
        &self.state
    }

    /// Whether the history is still streaming in.
    pub fn is_loading(&self) -> bool {
        matches!(self.state, LoadState::Loading { .. })
    }

    /// How many commits have arrived so far.
    pub fn commit_count(&self) -> usize {
        self.items.len()
    }

    /// The short hash of the selected commit, for the details header.
    pub fn selected_short(&self) -> Option<SharedString> {
        self.selected
            .and_then(|ix| self.rows().get(ix))
            .map(|item| {
                let mut hash = item.commit.id.to_string();
                hash.truncate(7);
                hash.into()
            })
    }

    /// The selected commit, for the details dock.
    pub fn selected_commit(&self) -> Option<Arc<CommitInfo>> {
        self.selected
            .and_then(|ix| self.rows().get(ix))
            .map(|item| item.commit.clone())
    }
}

/// Closing the view (or switching repositories) must not leave `git log`
/// running: the task is dropped with the view, but its blocking read may be
/// pages away, so the children are killed here too.
impl Drop for HistoryView {
    fn drop(&mut self) {
        self.log_killer.kill();
        self.count_killer.kill();
    }
}

impl Render for HistoryView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The pane's own width is only known after layout. A container query
        // hands it back in prepaint, so the table is rebuilt for the width the
        // pane really got — no measure-and-notify round trip, no stale frame.
        let view = cx.entity().downgrade();
        container_query(move |size, _window, cx| {
            view.update(cx, |view, cx| view.render_at(f32::from(size.width), cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
    }
}

fn next_page(
    mut stream: LogStream,
    mut graph: GraphBuilder<Oid>,
) -> (LogStream, GraphBuilder<Oid>, Page) {
    let page = stream
        .next_chunk(PAGE)
        .map_err(|e| Failure::from_error(&e))
        .map(|commits| {
            commits
                .into_iter()
                .map(|c| {
                    let row = graph.push(c.id, &c.parents);
                    (c, row)
                })
                .collect()
        });
    (stream, graph, page)
}

/// Lays out the commits of one day as a graph of their own: only parents that
/// are on the same day are drawn, like the design's filtered history.
fn layout_day(commits: Vec<CommitInfo>) -> Vec<(CommitInfo, Row<Oid>)> {
    let ids: HashSet<Oid> = commits.iter().map(|c| c.id).collect();
    let mut graph = GraphBuilder::new();
    commits
        .into_iter()
        .map(|c| {
            let parents: Vec<Oid> = c
                .parents
                .iter()
                .copied()
                .filter(|p| ids.contains(p))
                .collect();
            let row = graph.push(c.id, &parents);
            (c, row)
        })
        .collect()
}

/// Lays out a branch's commits as a graph of their own: only parents in the
/// list are drawn. A merge keeps a hollow dot even when its merged-in parent is
/// outside the list; its stub is painted from `merged_from`.
fn layout_branch(log: &BranchLog) -> Vec<(CommitInfo, Row<Oid>)> {
    layout_day(log.commits.clone())
        .into_iter()
        .map(|(commit, mut row)| {
            row.is_merge |= log.merged_from.contains_key(&commit.id);
            (commit, row)
        })
        .collect()
}

#[cfg(test)]
mod tests;
