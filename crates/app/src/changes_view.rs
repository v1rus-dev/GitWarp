//! Local changes: the two file lists, the selected file's diff with stage
//! controls, and the commit box.
//!
//! All repository work runs on the background executor. The view only holds
//! the answer: the status snapshot, the selected file's diff and the picks the
//! user made for line-level staging.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    actions, canvas, div, point, px, size, uniform_list, AnyElement, App, AppContext, Bounds,
    Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, ParentElement, Pixels,
    Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, StyledText,
    Subscription, Task, TextRun, UniformListScrollHandle, Window,
};

use git_core::{
    ChangeKind, ConflictSide, Error, FileDiff, Git, HunkPick, Operation, Repo, WorkingFile,
    WorkingStatus, WorktreeFile,
};
use ui::actions::{key_binding, Cancel, SelectNext, SelectPrev};
use ui::components::toast::{self, ToastKind};
use ui::metrics::{FONT_MONO, FS_SM, FS_XS, MONO};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{
    Banner, BannerKind, Button, ButtonSize, CountPill, FileRow, IconName, Scrollbar, SegmentItem,
    Segmented, SelectableText, Skeleton, Switch, TextArea, TextAreaEvent,
};

use crate::conflict_editor::{self, ConflictEditor, EditorEvent};
use crate::diff_model::{
    build_rows_with, build_split_rows, max_columns, DiffRow, RowKind, SplitCell, SplitCellKind,
    SplitRow,
};
use crate::settings::DiffLayout;

/// The width of the two file lists.
pub const FILES_WIDTH: f32 = 310.;
const DIFF_ROW: f32 = 22.;
const DIFF_GUTTER: f32 = 44.;
const DIFF_MARKER: f32 = 16.;
/// The subject line's soft limit, for the character guides and counter.
pub const SUBJECT_LIMIT: usize = 50;
/// The body's soft line-length limit.
pub const BODY_LIMIT: usize = 72;

/// Emitted when a commit succeeded, so the shell can reload the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesEvent {
    Committed,
    /// A commit the user asked to push succeeded; the shell starts the push.
    PushAfterCommit,
    /// The merge in progress was aborted. `merge --abort` does not move HEAD,
    /// but the index, the work tree and the sidebar state changed.
    MergeAborted,
}

/// Which side of the index a file row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Unmerged paths of a merge in progress.
    Conflicted,
    Unstaged,
    Staged,
}

impl Side {
    fn staged(self) -> bool {
        self == Self::Staged
    }
}

/// One selected row: its side and index in that side's list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub side: Side,
    pub index: usize,
}

/// What the view knows about the work tree.
#[derive(Clone, Debug)]
pub enum StatusState {
    /// A read is running; carries the last loaded status so counts and the
    /// banner keep their values instead of flashing to zero during a reload.
    Loading(Option<Arc<WorkingStatus>>),
    Loaded(Arc<WorkingStatus>),
    /// The read failed; keeps the last loaded status (as `Loading` does) so a
    /// merge's conflict count and banner do not reset to "all resolved".
    Failed(String, Option<Arc<WorkingStatus>>),
}

/// One file's diff, flattened into the rows the two layouts paint.
#[derive(Clone, Debug)]
pub struct ChangesDiff {
    pub diff: FileDiff,
    pub rows: Vec<DiffRow>,
    pub split_rows: Vec<SplitRow>,
    pub columns: usize,
}

/// What the diff pane knows about the selected file.
#[derive(Clone, Debug, Default)]
pub enum DiffState {
    #[default]
    Empty,
    Loading,
    Loaded(Arc<ChangesDiff>),
    /// The work-tree file of a conflicted path, markers and all.
    Conflict(Arc<ConflictFile>),
    Failed(String),
}

/// How a line of a conflicted file is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    Plain,
    /// `<<<<<<<`, `|||||||`, `=======` or `>>>>>>>`.
    Marker,
    /// Between `<<<<<<<` and `=======` (the checked-out side).
    Ours,
    /// Between `=======` and `>>>>>>>` (the merged side).
    Theirs,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictLine {
    pub text: SharedString,
    pub kind: ConflictKind,
}

/// The work-tree content of a conflicted path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictFile {
    pub lines: Vec<ConflictLine>,
    /// Longest line, in characters, for the pane width.
    pub columns: usize,
    pub binary: bool,
    /// The path is not in the work tree (both sides deleted it).
    pub missing: bool,
}

/// What a stopped merge adds to the view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeInfo {
    /// The branch being merged, from the merge message (a squash has none).
    pub branch: Option<String>,
    /// The prepared commit message (`MERGE_MSG` or `SQUASH_MSG`).
    pub message: Option<String>,
}

/// Whether the merge info of a fresh quiet read matches the shown one. The
/// commit message is only read for the first status of a merge (the later reads
/// carry `None`), so it counts only when the new read has one.
fn merge_unchanged(shown: &Option<MergeInfo>, new: &Option<MergeInfo>) -> bool {
    match (shown, new) {
        (None, None) => true,
        (Some(shown), Some(new)) => {
            shown.branch == new.branch && (new.message.is_none() || shown.message == new.message)
        }
        _ => false,
    }
}

/// Whether the box still holds the untouched prefill text, so it can be
/// cleared when the merge ended without a commit. A prefill only goes into an
/// empty box, so "undo" is always "empty it".
fn prefill_untouched(current: &str, prefill: &str) -> bool {
    current.trim_end() == prefill.trim_end()
}

/// Where the conflict menu opens.
#[derive(Clone, Copy)]
enum MenuAnchor {
    /// At the pointer (right click).
    Pointer(gpui::Point<Pixels>),
    /// Under a control or row (keyboard, the "…" button).
    Bounds(Bounds<Pixels>),
}

/// Anchors a menu to `bounds`; before the first paint there are none, and the
/// pointer is the fallback.
fn anchor_or_pointer(bounds: Option<Bounds<Pixels>>, window: &Window) -> MenuAnchor {
    bounds.map_or_else(
        || MenuAnchor::Pointer(window.mouse_position()),
        MenuAnchor::Bounds,
    )
}

/// An invisible canvas filling its parent that records the parent's painted
/// bounds in `slot` under `index`.
fn bounds_probe(
    slot: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    index: usize,
) -> impl IntoElement {
    canvas(
        |bounds, _, _| bounds,
        move |_, bounds, _, _| {
            slot.borrow_mut().insert(index, bounds);
        },
    )
    .absolute()
    .inset_0()
}

/// The state of one group's virtualised file list.
struct FileList {
    scroll: UniformListScrollHandle,
    /// Takes the focus of a row that is no longer drawn, so the row keys keep
    /// working: a row's own focus handle dies with the row.
    focus: FocusHandle,
}

impl FileList {
    fn new(cx: &mut App) -> Self {
        Self {
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle().tab_stop(false),
        }
    }
}

/// The texts every row of a group shares.
struct RowTips {
    stage: SharedString,
    discard: SharedString,
}

impl RowTips {
    fn new(side: Side, cx: &App) -> Self {
        let unstaged = side == Side::Unstaged;
        let stage = match (
            unstaged,
            crate::settings_ui::keybindings::key_cap(cx, "stage"),
        ) {
            (true, Some(cap)) => ui::t!("changes.row.stage_with_key", cap = cap),
            (false, Some(cap)) => ui::t!("changes.row.unstage_with_key", cap = cap),
            (true, None) => ui::t!("changes.row.stage"),
            (false, None) => ui::t!("changes.row.unstage"),
        };
        let discard = match crate::settings_ui::keybindings::key_cap(cx, "discard") {
            Some(cap) => ui::t!("changes.row.discard_with_key", cap = cap.replace(' ', "+")),
            None => ui::t!("changes.row.discard"),
        };
        Self {
            stage: stage.to_string().into(),
            discard: discard.to_string().into(),
        }
    }
}

/// The key context of a group's rows. A conflicted row also gets
/// `changes-conflict`, for the keys that open its resolve menu.
fn row_context(side: Side) -> &'static str {
    if side == Side::Conflicted {
        "changes-file changes-conflict"
    } else {
        "changes-file"
    }
}

/// One consistent read of the work tree.
#[derive(Debug)]
pub struct Snapshot {
    pub status: WorkingStatus,
    /// `Some` while a merge or squash is in progress.
    pub merge: Option<MergeInfo>,
    /// Whatever operation the repository is stopped in.
    pub operation: Operation,
}

/// How a conflicted path is resolved from the row menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resolve {
    Take(ConflictSide),
    MarkResolved,
}

pub struct ChangesView {
    path: PathBuf,
    git: Result<Arc<Git>, Arc<Error>>,
    /// Written only through [`Self::set_state`], which keeps `counts` in step.
    state: StatusState,
    /// The counters of `state`, so drawing them does not recount the paths.
    counts: ChangeCounts,
    generation: u64,
    /// The generation of the running status read, unless a newer status has
    /// taken its place.
    in_flight: Option<u64>,
    /// A quiet refresh was asked for while it could not start.
    again: bool,
    /// Status reads started, for tests.
    #[cfg(test)]
    reads: usize,
    selection: Option<Selection>,
    /// The last status read moved the selection to another group, so a row
    /// that is gone must not leave the row keys on its old list.
    selection_moved: bool,
    diff: DiffState,
    diff_generation: u64,
    /// The running diff or conflict read. Replacing or dropping it cancels a
    /// read that has not started; a git process already running still finishes.
    diff_task: Option<Task<()>>,
    /// Diff and conflict reads started on the background executor, for tests.
    #[cfg(test)]
    diff_reads: Arc<std::sync::atomic::AtomicUsize>,
    /// A path the next loaded status should select (see [`Self::select_path`]).
    wanted: Option<String>,
    /// Picked `(hunk, line)` pairs for line-level staging.
    picked: HashSet<(usize, usize)>,
    pick_anchor: Option<(usize, usize)>,
    /// The row whose discard button is waiting for confirmation.
    confirming_discard: Option<Selection>,
    message: Entity<TextArea>,
    _message_events: Subscription,
    amend: bool,
    /// The message the user typed before amend replaced it.
    draft: Option<String>,
    busy: bool,
    /// The merge in progress, if any; read with every status.
    merge: Option<MergeInfo>,
    /// The operation the repository is stopped in, read with every status.
    operation: Operation,
    /// What the merge prefill put in the box, to take it out again if the
    /// merge ends without a commit.
    prefill: Option<String>,
    /// The banner asks to confirm the abort.
    confirming_abort: bool,
    /// "Keep merging" of the abort confirm: focused when the confirm opens.
    keep_focus: FocusHandle,
    /// Painted bounds of the drawn conflicted rows' "…" buttons (by index),
    /// to anchor the resolve menu.
    conflict_button_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    /// The conflict editor, while it replaces the lists and the diff.
    editor: Option<(Entity<ConflictEditor>, Subscription)>,
    /// The editor went away without a window at hand: focus the view on the
    /// next paint so its keys keep working.
    refocus: bool,
    focus: FocusHandle,
    conflicts_list: FileList,
    unstaged_list: FileList,
    staged_list: FileList,
    _focus_lost: Subscription,
    diff_scroll: UniformListScrollHandle,
    mono_cell: Pixels,
    layout: DiffLayout,
}

impl ChangesView {
    pub fn new(
        path: PathBuf,
        git: Result<Arc<Git>, Arc<Error>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| {
            let mut input = TextArea::new(window, cx);
            input.set_placeholder("feat(graph): …", cx);
            input.set_font_family(FONT_MONO, cx);
            input.set_height(px(104.), cx);
            input
        });
        let message_events = cx.subscribe(&message, |_, _, event: &TextAreaEvent, cx| {
            let TextAreaEvent::Changed(_) = event;
            cx.notify();
        });
        let mono_size = cx
            .try_global::<crate::AppSettings>()
            .map(|state| px(f32::from(state.settings.mono_font_size)))
            .unwrap_or(MONO);
        let mono_cell = window
            .text_system()
            .ch_advance(
                window.text_system().resolve_font(&gpui::font(FONT_MONO)),
                mono_size,
            )
            .unwrap_or(px(7.2));
        let layout = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.diff_layout)
            .unwrap_or_default();
        let focus_lost = cx.on_focus_lost(window, Self::restore_list_focus);
        let mut view = Self {
            path,
            git,
            state: StatusState::Loading(None),
            counts: ChangeCounts::default(),
            generation: 0,
            in_flight: None,
            again: false,
            #[cfg(test)]
            reads: 0,
            selection: None,
            selection_moved: false,
            diff: DiffState::Empty,
            diff_generation: 0,
            diff_task: None,
            #[cfg(test)]
            diff_reads: Arc::default(),
            wanted: None,
            picked: HashSet::new(),
            pick_anchor: None,
            confirming_discard: None,
            message,
            _message_events: message_events,
            amend: false,
            draft: None,
            busy: false,
            merge: None,
            operation: Operation::None,
            prefill: None,
            confirming_abort: false,
            keep_focus: cx.focus_handle().tab_stop(true),
            conflict_button_bounds: Rc::default(),
            editor: None,
            refocus: false,
            focus: cx.focus_handle().tab_stop(false),
            conflicts_list: FileList::new(cx),
            unstaged_list: FileList::new(cx),
            staged_list: FileList::new(cx),
            _focus_lost: focus_lost,
            diff_scroll: UniformListScrollHandle::new(),
            mono_cell,
            layout,
        };
        view.start_status(cx);
        view
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn file_list(&self, side: Side) -> &FileList {
        match side {
            Side::Conflicted => &self.conflicts_list,
            Side::Unstaged => &self.unstaged_list,
            Side::Staged => &self.staged_list,
        }
    }

    /// Hands the focus of a row that is gone (scrolled off screen, or no
    /// longer listed) to its group's list.
    fn restore_list_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = window.focus_lost_restore_target(cx) else {
            return;
        };
        // A list takes no focus once it is emptied or the selection has moved
        // to another group: its keys would act there.
        let status = self.status();
        if !self.selection_moved
            && SIDES.into_iter().any(|side| {
                self.file_list(side).focus == target
                    && status.is_some_and(|status| !files_of(status, side).is_empty())
            })
        {
            window.focus(&target, cx);
        }
    }

    /// The status once loaded; `None` while loading or after a failure, so the
    /// lists, the diff selection and the commit box show their empty state.
    pub fn status(&self) -> Option<&WorkingStatus> {
        match &self.state {
            StatusState::Loaded(status) => Some(status),
            _ => None,
        }
    }

    /// The counters of [`Self::status`]: empty while loading or after a
    /// failure.
    pub(crate) fn change_counts(&self) -> ChangeCounts {
        self.counts
    }

    fn set_state(&mut self, state: StatusState) {
        self.counts = match &state {
            StatusState::Loaded(status) => change_counts(Some(status)),
            _ => ChangeCounts::default(),
        };
        self.state = state;
        self.conflict_button_bounds.borrow_mut().clear();
    }

    fn last_arc(&self) -> Option<Arc<WorkingStatus>> {
        match &self.state {
            StatusState::Loaded(status)
            | StatusState::Loading(Some(status))
            | StatusState::Failed(_, Some(status)) => Some(status.clone()),
            _ => None,
        }
    }

    /// The last loaded status, kept through a reload or a failed read. Only the
    /// data accessors (counts, the banner and commit rules) go by it, never
    /// what is rendered.
    fn last_status(&self) -> Option<&WorkingStatus> {
        match &self.state {
            StatusState::Loaded(status)
            | StatusState::Loading(Some(status))
            | StatusState::Failed(_, Some(status)) => Some(status),
            _ => None,
        }
    }

    /// Unstaged paths, conflicted ones not included (see [`Self::conflicted_count`]).
    pub fn unstaged_count(&self) -> usize {
        self.last_status().map_or(0, WorkingStatus::unstaged_count)
    }

    pub fn staged_count(&self) -> usize {
        self.last_status().map_or(0, WorkingStatus::staged_count)
    }

    pub fn conflicted_count(&self) -> usize {
        self.last_status()
            .map_or(0, WorkingStatus::conflicted_count)
    }

    /// Every path with local work: staged, unstaged and conflicted.
    pub fn dirty_count(&self) -> usize {
        self.staged_count() + self.unstaged_count() + self.conflicted_count()
    }

    /// The operation the repository is stopped in, as of the last status.
    pub fn operation(&self) -> Operation {
        self.operation
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.state, StatusState::Loading(_))
    }

    pub fn failure(&self) -> Option<&str> {
        match &self.state {
            StatusState::Failed(error, _) => Some(error),
            _ => None,
        }
    }

    /// Reloads the status, e.g. when the view becomes visible or the work tree
    /// changed outside the app.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // The view becoming visible again drops a half-answered abort confirm.
        self.confirming_abort = false;
        self.start_status(cx);
    }

    /// [`Self::refresh_quiet`] for a change found outside the app. Like
    /// [`Self::refresh`] it drops a half-answered abort confirm.
    pub fn refresh_outside(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.confirming_abort) {
            cx.notify();
        }
        self.refresh_quiet(cx);
    }

    fn file(&self, selection: Selection) -> Option<&WorkingFile> {
        files_of(self.status()?, selection.side).get(selection.index)
    }

    fn selection_path(&self) -> Option<(Side, String)> {
        let selection = self.selection?;
        self.file(selection)
            .map(|file| (selection.side, file.path.clone()))
    }

    /// Whether the commit message holds text the user typed (a blank message
    /// is not a draft).
    pub(crate) fn has_draft(&self, cx: &App) -> bool {
        !self.message.read(cx).text().trim().is_empty()
    }

    /// Status reads started so far.
    #[cfg(test)]
    pub(crate) fn reads(&self) -> usize {
        self.reads
    }

    /// Whether an operation of this view (stage, commit, discard...) is running.
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// [`Self::refresh`] for changes made outside the app: the loaded state
    /// stays on screen (no `Loading` flash, no empty list) and a status equal
    /// to the shown one is dropped.
    ///
    /// Never piles reads up or drops a running one: while a status is being
    /// read, any number of calls make exactly one more read after it. While an
    /// operation of this view is running the read waits: a successful
    /// operation brings its own status, after a failed one the read starts.
    pub fn refresh_quiet(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.in_flight.is_some() {
            self.again = true;
            return;
        }
        self.again = false;
        self.start_status_with(true, cx);
    }

    fn start_status(&mut self, cx: &mut Context<Self>) {
        self.start_status_with(false, cx);
    }

    fn start_status_with(&mut self, quiet: bool, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let previous = self.selection_path();
        if !quiet {
            self.set_state(StatusState::Loading(self.last_arc()));
            self.again = false;
        }
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.set_state(StatusState::Failed(error.to_string(), None));
                cx.notify();
                return;
            }
        };
        let path = self.path.clone();
        let need_message = self.merge.is_none();
        self.in_flight = Some(generation);
        #[cfg(test)]
        {
            self.reads += 1;
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &path).map_err(|error| error.to_string())?;
                    read_snapshot(&repo, need_message)
                })
                .await;
            this.update(cx, |view, cx| {
                view.finish_read(generation, quiet, previous, result, cx)
            })
            .ok();
        })
        .detach();
        if !quiet {
            cx.notify();
        }
    }

    /// Applies the answer of a status read, then starts the quiet read asked
    /// for meanwhile. The late answer of a superseded read leaves the newer
    /// read's bookkeeping alone.
    fn finish_read(
        &mut self,
        generation: u64,
        quiet: bool,
        previous: Option<(Side, String)>,
        result: Result<Snapshot, String>,
        cx: &mut Context<Self>,
    ) {
        if quiet {
            self.set_status_quiet(generation, previous, result, cx);
        } else {
            self.set_status(generation, previous, result, cx);
        }
        // Outside `set_status_quiet`, which returns early for an equal status.
        if self.in_flight == Some(generation) {
            self.in_flight = None;
            if self.again {
                self.refresh_quiet(cx);
            }
        }
    }

    /// [`Self::set_status`] that leaves the list alone when the read equals the
    /// status on screen, so a no-op refresh does not reset the selection or the
    /// picked rows. The selected file's diff is still re-read quietly.
    fn set_status_quiet(
        &mut self,
        generation: u64,
        previous: Option<(Side, String)>,
        result: Result<Snapshot, String>,
        cx: &mut Context<Self>,
    ) {
        // A wanted path needs the full path through `set_status`.
        if generation == self.generation && self.wanted.is_none() {
            if let (Ok(snapshot), StatusState::Loaded(shown)) = (&result, &self.state) {
                if **shown == snapshot.status
                    && self.operation == snapshot.operation
                    && merge_unchanged(&self.merge, &snapshot.merge)
                {
                    // Same list, but a file can change under the same counts (one line
                    // swapped for another), so the open diff is re-read, in place.
                    self.start_diff_with(true, cx);
                    return;
                }
            }
        }
        self.set_status(generation, previous, result, cx);
    }

    fn set_status(
        &mut self,
        generation: u64,
        previous: Option<(Side, String)>,
        result: Result<Snapshot, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let (status, merge, operation) = match result {
            Ok(snapshot) => (
                Arc::new(snapshot.status),
                snapshot.merge,
                snapshot.operation,
            ),
            Err(error) => {
                self.set_state(StatusState::Failed(error, self.last_arc()));
                self.diff = DiffState::Empty;
                // An editor waiting for the status of its save must not wait
                // for ever.
                if let Some((editor, _)) = &self.editor {
                    editor.update(cx, |editor, cx| editor.status_failed(cx));
                }
                cx.notify();
                return;
            }
        };
        let wanted = self.wanted.take();
        let previous_side = previous.as_ref().map(|(side, _)| *side);
        let selection = wanted
            .and_then(|path| locate(&status, Side::Unstaged, &path))
            .or_else(|| previous.and_then(|(side, path)| locate(&status, side, &path)))
            .or_else(|| {
                SIDES.into_iter().find_map(|side| {
                    (!files_of(&status, side).is_empty()).then_some(Selection { side, index: 0 })
                })
            });
        self.selection_moved =
            previous_side.is_some_and(|side| selection.is_some_and(|new| new.side != side));
        self.selection = selection;
        self.picked.clear();
        self.pick_anchor = None;
        self.confirming_discard = None;
        self.operation = operation;
        self.set_state(StatusState::Loaded(status));
        self.apply_merge(merge, cx);
        self.start_diff(cx);
        self.sync_editor(cx);
        cx.notify();
    }

    /// Takes the merge state of a fresh status: a stopped merge pre-fills the
    /// commit box once and rules amend out.
    fn apply_merge(&mut self, merge: Option<MergeInfo>, cx: &mut Context<Self>) {
        match &merge {
            Some(info) => {
                if self.amend {
                    self.set_amend(false, cx);
                }
                let current = self.message.read(cx).text().to_string();
                // Only the first status of a merge prefills (`self.merge` is
                // still `None` then); later reloads leave the box alone.
                if self.merge.is_none() && current.trim().is_empty() {
                    if let Some(message) = info.message.clone().filter(|text| !text.is_empty()) {
                        self.prefill = Some(message.clone());
                        self.message
                            .update(cx, |input, cx| input.set_text(message, cx));
                    }
                }
            }
            None => {
                // The merge ended: after a commit the box is already empty; after
                // an abort (here or outside the app) an untouched prefill goes.
                if let Some(prefill) = self.prefill.take() {
                    let current = self.message.read(cx).text().to_string();
                    if prefill_untouched(&current, &prefill) {
                        self.message.update(cx, |input, cx| input.set_text("", cx));
                    }
                }
                self.confirming_abort = false;
            }
        }
        self.merge = merge;
    }

    /// Selects the file at `path` (relative to the repository). A status being
    /// read, or the next one, applies it when the file is in it; a path that is
    /// not among the changes leaves the selection as it is.
    pub(crate) fn select_path(&mut self, path: &str, cx: &mut Context<Self>) {
        let found = self
            .status()
            .and_then(|status| locate(status, Side::Unstaged, path));
        // `status()` is only there once loaded, so a hit needs no later status.
        match found {
            Some(found) => {
                self.wanted = None;
                self.select(found.side, found.index, cx);
            }
            None => self.wanted = Some(path.to_owned()),
        }
    }

    /// The selected file's path, for tests.
    #[cfg(test)]
    pub(crate) fn selected_path_for_test(&self) -> Option<String> {
        self.selection_path().map(|(_, path)| path)
    }

    /// Moves the file selection through both lists with the arrow keys.
    fn step_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        // The lists are hidden behind the conflict editor.
        if self.editor.is_some() {
            return;
        }
        let Some(status) = self.status() else {
            return;
        };
        let mut rows = Vec::new();
        for side in SIDES {
            rows.extend((0..files_of(status, side).len()).map(|index| Selection { side, index }));
        }
        if rows.is_empty() {
            return;
        }
        let current = self
            .selection
            .and_then(|selection| rows.iter().position(|row| *row == selection))
            .unwrap_or(0) as isize;
        let next = current
            .saturating_add(step)
            .clamp(0, rows.len() as isize - 1) as usize;
        let selection = rows[next];
        self.select(selection.side, selection.index, cx);
    }

    /// Selects a file row and loads its diff.
    fn select(&mut self, side: Side, index: usize, cx: &mut Context<Self>) {
        let selection = Selection { side, index };
        if self.selection == Some(selection) {
            return;
        }
        self.selection = Some(selection);
        self.selection_moved = false;
        self.picked.clear();
        self.pick_anchor = None;
        self.confirming_discard = None;
        self.confirming_abort = false;
        self.start_diff(cx);
        cx.notify();
    }

    fn start_diff(&mut self, cx: &mut Context<Self>) {
        self.start_diff_with(false, cx);
    }

    /// `quiet` keeps the shown diff and its scroll position until the new one
    /// arrives (a refresh for an outside change, not a new selection).
    fn start_diff_with(&mut self, quiet: bool, cx: &mut Context<Self>) {
        // The conflict editor covers the diff pane: leave the hidden pane alone
        // (the editor's close reloads it).
        if self.editor.is_some() {
            return;
        }
        self.diff_generation = self.diff_generation.wrapping_add(1);
        let generation = self.diff_generation;
        if !quiet {
            self.diff_scroll = UniformListScrollHandle::new();
        }
        self.diff_task = None;
        let Some(selection) = self.selection else {
            self.diff = DiffState::Empty;
            return;
        };
        let Some(file) = self.file(selection).cloned() else {
            self.diff = DiffState::Empty;
            return;
        };
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                self.diff = DiffState::Failed(error.to_string());
                cx.notify();
                return;
            }
        };
        if !quiet {
            self.diff = DiffState::Loading;
        }
        let path = self.path.clone();
        #[cfg(test)]
        let reads = self.diff_reads.clone();
        if selection.side == Side::Conflicted {
            self.diff_task = Some(cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        #[cfg(test)]
                        reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        read_conflict(git, &path, &file.path)
                    })
                    .await;
                this.update(cx, |view, cx| view.set_conflict(generation, result, cx))
                    .ok();
            }));
            if !quiet {
                cx.notify();
            }
            return;
        }
        let staged = selection.side.staged();
        let settings = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.clone())
            .unwrap_or_default();
        let options = settings.diff_options();
        let word_highlight = settings.diff_word_highlight;
        self.diff_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(test)]
                    reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    read_diff(git, &path, &file, staged, options, word_highlight)
                })
                .await;
            this.update(cx, |view, cx| view.set_diff(generation, result, cx))
                .ok();
        }));
        if !quiet {
            cx.notify();
        }
    }

    fn set_diff(
        &mut self,
        generation: u64,
        result: Result<ChangesDiff, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.diff_generation {
            return;
        }
        self.diff = match result {
            Ok(data) => DiffState::Loaded(Arc::new(data)),
            Err(error) => DiffState::Failed(error),
        };
        cx.notify();
    }

    fn set_conflict(
        &mut self,
        generation: u64,
        result: Result<ConflictFile, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.diff_generation {
            return;
        }
        self.diff = match result {
            Ok(data) => DiffState::Conflict(Arc::new(data)),
            Err(error) => DiffState::Failed(error),
        };
        cx.notify();
    }

    fn diff_data(&self) -> Option<Arc<ChangesDiff>> {
        match &self.diff {
            DiffState::Loaded(data) => Some(data.clone()),
            _ => None,
        }
    }

    fn set_layout(&mut self, layout: DiffLayout, cx: &mut Context<Self>) {
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        self.diff_scroll = UniformListScrollHandle::new();
        crate::update_settings(cx, |settings| settings.diff_layout = layout);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_message_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.message
            .update(cx, |input, cx| input.set_text(text, cx));
    }

    fn set_amend(&mut self, amend: bool, cx: &mut Context<Self>) {
        if self.amend == amend || (amend && self.merge.is_some()) {
            return;
        }
        self.amend = amend;
        let current = self.message.read(cx).text().to_string();
        if amend {
            self.draft = Some(current);
            if let Some(head) = self.status().and_then(|status| status.head.as_ref()) {
                let message = head.message.trim_end().to_string();
                self.message
                    .update(cx, |input, cx| input.set_text(message, cx));
            }
        } else if let Some(draft) = self.draft.take() {
            self.message
                .update(cx, |input, cx| input.set_text(draft, cx));
        }
        cx.notify();
    }

    fn toggle_pick(&mut self, hunk: usize, line: usize, shift: bool, cx: &mut Context<Self>) {
        let Some(selection) = self.selection else {
            return;
        };
        if !self.can_pick(selection) {
            return;
        }
        if shift {
            if let Some((anchor_hunk, anchor_line)) = self.pick_anchor {
                if anchor_hunk == hunk {
                    let (from, to) = if anchor_line <= line {
                        (anchor_line, line)
                    } else {
                        (line, anchor_line)
                    };
                    for index in from..=to {
                        self.picked.insert((hunk, index));
                    }
                    cx.notify();
                    return;
                }
            }
        }
        let key = (hunk, line);
        if !self.picked.remove(&key) {
            self.picked.insert(key);
        }
        self.pick_anchor = Some(key);
        cx.notify();
    }

    /// Line picking works on the unstaged side for additions, modifications
    /// and deletions, and on the staged side only for modifications: those
    /// are the patches that can be reversed line by line.
    fn can_pick(&self, selection: Selection) -> bool {
        let Some(file) = self.file(selection) else {
            return false;
        };
        if selection.side == Side::Unstaged {
            matches!(
                file.kind,
                ChangeKind::Added | ChangeKind::Modified | ChangeKind::Deleted
            )
        } else {
            file.kind == ChangeKind::Modified
        }
    }

    fn picked_in(&self, hunk: usize) -> usize {
        self.picked
            .iter()
            .filter(|(picked_hunk, _)| *picked_hunk == hunk)
            .count()
    }

    fn picks(&self, hunk: usize) -> Vec<HunkPick> {
        let mut lines: Vec<usize> = self
            .picked
            .iter()
            .filter(|(picked_hunk, _)| *picked_hunk == hunk)
            .map(|(_, line)| *line)
            .collect();
        lines.sort_unstable();
        if lines.is_empty() {
            vec![HunkPick::whole(hunk)]
        } else {
            vec![HunkPick::lines(hunk, lines)]
        }
    }

    fn stage_hunk(&mut self, hunk: usize, cx: &mut Context<Self>) {
        let Some(selection) = self.selection else {
            return;
        };
        let Some(file) = self.file(selection).cloned() else {
            return;
        };
        let Some(data) = self.diff_data() else {
            return;
        };
        let picks = self.picks(hunk);
        let picked = picks[0].lines.as_ref().map_or(0, Vec::len);
        let staged = selection.side.staged();
        let notice = match (picked > 0, staged) {
            (true, true) => ui::i18n::t_count("changes.notice.unstaged_lines", picked as u64, &[]),
            (true, false) => ui::i18n::t_count("changes.notice.staged_lines", picked as u64, &[]),
            (false, true) => ui::t!(
                "changes.notice.unstaged_hunk",
                n = hunk + 1,
                path = file.path
            ),
            (false, false) => ui::t!("changes.notice.staged_hunk", n = hunk + 1, path = file.path),
        }
        .to_string();
        self.picked.clear();
        self.pick_anchor = None;
        self.start_action(cx, move |repo| {
            if staged {
                repo.unstage_selection(&file, &data.diff, &picks)?;
            } else {
                repo.stage_selection(&file, &data.diff, &picks)?;
            }
            Ok(notice)
        });
    }

    /// Space on a file row: stages the selected unstaged file, or unstages the
    /// selected staged one.
    fn stage_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(selection) = self.selection {
            self.stage_file(selection.side, selection.index, cx);
        }
    }

    /// Ctrl+Shift+Z on a file row: asks to discard the selected unstaged file
    /// through the inline confirm bar, whatever the "confirm discard" setting
    /// says — a key press never discards on its own.
    fn ask_discard_selected(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(selection) = self.selection.filter(|s| s.side == Side::Unstaged) {
            if self.file(selection).is_some() {
                self.confirming_discard = Some(selection);
                cx.notify();
            }
        }
    }

    fn stage_file(&mut self, side: Side, index: usize, cx: &mut Context<Self>) {
        // A conflicted path is only resolved on purpose, from its menu: Space
        // must not mark it resolved with the markers still in it.
        if side == Side::Conflicted {
            return;
        }
        let Some(file) = self
            .status()
            .and_then(|status| files_of(status, side).get(index))
            .cloned()
        else {
            return;
        };
        let path = file.path.clone();
        let staged = side.staged();
        let notice = if staged {
            ui::t!("changes.notice.unstaged_file", path = path)
        } else {
            ui::t!("changes.notice.staged_file", path = path)
        }
        .to_string();
        self.start_action(cx, move |repo| {
            if staged {
                repo.unstage(std::slice::from_ref(&path))?;
            } else {
                repo.stage(std::slice::from_ref(&path))?;
            }
            Ok(notice)
        });
    }

    pub(crate) fn stage_all(&mut self, side: Side, cx: &mut Context<Self>) {
        let Some(status) = self.status() else {
            return;
        };
        if side == Side::Conflicted {
            return;
        }
        let paths: Vec<String> = files_of(status, side)
            .iter()
            .map(|file| file.path.clone())
            .collect();
        if paths.is_empty() {
            return;
        }
        let staged = side.staged();
        let notice = if staged {
            ui::i18n::t_count("changes.notice.unstaged_files", paths.len() as u64, &[])
        } else {
            ui::i18n::t_count("changes.notice.staged_files", paths.len() as u64, &[])
        }
        .to_string();
        self.start_action(cx, move |repo| {
            if staged {
                repo.unstage(&paths)?;
            } else {
                repo.stage(&paths)?;
            }
            Ok(notice)
        });
    }

    fn discard(&mut self, side: Side, index: usize, cx: &mut Context<Self>) {
        if side == Side::Conflicted {
            return;
        }
        let Some(file) = self
            .status()
            .and_then(|status| files_of(status, side).get(index))
            .cloned()
        else {
            return;
        };
        let path = file.path.clone();
        let untracked = file.untracked;
        let notice = ui::t!("changes.notice.discarded", path = path).to_string();
        self.confirming_discard = None;
        self.start_action(cx, move |repo| {
            if untracked {
                repo.discard(&[], std::slice::from_ref(&path))?;
            } else {
                repo.discard(std::slice::from_ref(&path), &[])?;
            }
            Ok(notice)
        });
    }

    /// Runs one repository mutation, then reloads the status.
    fn start_action<F>(&mut self, cx: &mut Context<Self>, action: F)
    where
        F: FnOnce(&Repo) -> git_core::Result<String> + Send + 'static,
    {
        self.start_action_emitting(None, cx, action);
    }

    /// [`Self::start_action`] that also tells the shell what happened once the
    /// action succeeded.
    fn start_action_emitting<F>(
        &mut self,
        event: Option<ChangesEvent>,
        cx: &mut Context<Self>,
        action: F,
    ) where
        F: FnOnce(&Repo) -> git_core::Result<String> + Send + 'static,
    {
        if self.busy {
            return;
        }
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                log::warn!("cannot change the work tree: {error}");
                return;
            }
        };
        self.busy = true;
        let path = self.path.clone();
        let need_message = self.merge.is_none();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &path).map_err(|error| error.to_string())?;
                    let notice = action(&repo).map_err(|error| error.to_string())?;
                    let snapshot = read_snapshot(&repo, need_message)?;
                    Ok::<_, String>((notice, snapshot))
                })
                .await;
            this.update_in(cx, |view, window, cx| {
                view.finish_action(result, event, window, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_action(
        &mut self,
        result: Result<(String, Snapshot), String>,
        event: Option<ChangesEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok((notice, snapshot)) => {
                toast::show(ToastKind::Ok, notice, window, cx);
                let previous = self.selection_path();
                self.apply_status(snapshot, previous, cx);
                if let Some(event) = event {
                    cx.emit(event);
                }
            }
            Err(error) => {
                toast::show(ToastKind::Error, error, window, cx);
                if self.again {
                    self.refresh_quiet(cx);
                }
                cx.notify();
            }
        }
    }

    fn apply_status(
        &mut self,
        status: Snapshot,
        previous: Option<(Side, String)>,
        cx: &mut Context<Self>,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        // This status is newer than any running or wanted read.
        self.in_flight = None;
        self.again = false;
        self.set_status(generation, previous, Ok(status), cx);
    }

    /// The label of the checked-out branch, or `HEAD` while detached.
    fn head_label(&self) -> String {
        self.status()
            .and_then(|status| status.branch.clone())
            .unwrap_or_else(|| "HEAD".to_string())
    }

    /// The name of the merged side: the branch from the merge message, or a
    /// neutral phrase when git's message has an unknown shape.
    fn incoming_label(&self) -> String {
        self.merge
            .as_ref()
            .and_then(|merge| merge.branch.clone())
            .unwrap_or_else(|| ui::t!("changes.conflict.incoming").to_string())
    }

    /// The name of one side of a conflict: the checked-out branch for ours,
    /// the merged one for theirs.
    fn side_label(&self, side: ConflictSide) -> String {
        match side {
            ConflictSide::Ours => self.head_label(),
            ConflictSide::Theirs => self.incoming_label(),
        }
    }

    /// Opens the conflict editor on the conflicted `path`. Only while an
    /// operation is stopped with conflicts.
    fn open_conflict_editor(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(git) = &self.git else {
            return;
        };
        let git = git.clone();
        let Some(status) = self.status() else {
            return;
        };
        if self.operation == Operation::None
            || !status.conflicted.iter().any(|file| file.path == path)
        {
            return;
        }
        let files = status
            .conflicted
            .iter()
            .map(|file| file.path.clone())
            .collect();
        let root = self.path.clone();
        let (ours, theirs) = (
            self.side_label(ConflictSide::Ours),
            self.side_label(ConflictSide::Theirs),
        );
        let editor = cx.new(|cx| ConflictEditor::new(git, root, files, path, ours, theirs, cx));
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |view, _, event: &EditorEvent, window, cx| {
                match event {
                    EditorEvent::Close => {
                        view.editor = None;
                        // The diff pane was not following the status while the
                        // editor covered it: catch up.
                        view.start_diff(cx);
                        window.focus(&view.focus, cx);
                        cx.notify();
                    }
                    // The status read that follows tells the editor what is
                    // left (see `sync_editor`).
                    EditorEvent::Saved | EditorEvent::Refresh => view.start_status(cx),
                }
            },
        );
        self.editor = Some((editor, subscription));
        cx.notify();
    }

    fn open_selected_conflict_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Side::Conflicted, path)) = self.selection_path() {
            self.open_conflict_editor(path, window, cx);
        }
    }

    /// Hands a fresh status to the open editor: it moves to the next
    /// conflicted file when its own was resolved, and the view takes the
    /// lists back when nothing is left.
    fn sync_editor(&mut self, cx: &mut Context<Self>) {
        let Some((editor, _)) = &self.editor else {
            return;
        };
        let editor = editor.clone();
        let files = self
            .status()
            .map(|status| status.conflicted.iter().map(|f| f.path.clone()).collect())
            .unwrap_or_default();
        let (ours, theirs) = (
            self.side_label(ConflictSide::Ours),
            self.side_label(ConflictSide::Theirs),
        );
        let keep = self.operation != Operation::None
            && editor.update(cx, |editor, cx| editor.sync(files, ours, theirs, cx));
        if !keep {
            self.editor = None;
            self.refocus = true;
            self.start_diff(cx);
        }
    }

    /// Resolves the conflicted `path` (see the row menu). The menu captures the
    /// path, not the row index: the list may have changed while the menu was
    /// open, and then the path is simply no longer conflicted.
    fn resolve_conflict(&mut self, path: String, how: Resolve, cx: &mut Context<Self>) {
        let still_conflicted = self
            .status()
            .is_some_and(|status| status.conflicted.iter().any(|file| file.path == path));
        if !still_conflicted {
            self.start_status(cx);
            return;
        }
        let notice = match how {
            Resolve::Take(side) => {
                ui::t!(
                    "changes.notice.took",
                    branch = self.side_label(side),
                    path = path
                )
            }
            Resolve::MarkResolved => ui::t!("changes.notice.marked_resolved", path = path),
        }
        .to_string();
        self.start_action(cx, move |repo| {
            match how {
                Resolve::Take(side) => repo.resolve_take(&path, side)?,
                Resolve::MarkResolved => repo.stage(std::slice::from_ref(&path))?,
            }
            Ok(notice)
        });
    }

    /// Abandons the merge (after the banner's inline confirm).
    fn abort_merge(&mut self, cx: &mut Context<Self>) {
        self.confirming_abort = false;
        let notice = if self.squashing() {
            ui::t!("changes.notice.squash_aborted")
        } else {
            ui::t!("changes.notice.merge_aborted")
        }
        .to_string();
        self.start_action_emitting(Some(ChangesEvent::MergeAborted), cx, move |repo| {
            repo.merge_abort()?;
            Ok(notice)
        });
        cx.notify();
    }

    /// Opens the menu of the selected conflicted row from the keyboard
    /// (Enter, Menu, Shift+F10), anchored under the row.
    fn open_selected_conflict_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selection) = self.selection.filter(|s| s.side == Side::Conflicted) else {
            return;
        };
        let Some(path) = self.file(selection).map(|file| file.path.clone()) else {
            return;
        };
        let bounds = self.reveal_conflict_row(selection.index, cx);
        let anchor = anchor_or_pointer(bounds, window);
        self.open_conflict_menu(path, anchor, window, cx);
    }

    /// Where the conflicted row `index` is, or will be once a row off screen
    /// is scrolled to the nearest edge (applied at the next paint). `None`
    /// before the list was first painted.
    fn reveal_conflict_row(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let row_height = cx.theme().row_height;
        let scroll = &self.conflicts_list.scroll;
        let (list, offset) = {
            let state = scroll.0.borrow();
            (state.base_handle.bounds(), state.base_handle.offset())
        };
        if list.size.height <= px(0.) {
            return None;
        }
        let top = list.top() + row_height * index as f32 + offset.y;
        let lowest = (list.bottom() - row_height).max(list.top());
        let top_on_screen = top.clamp(list.top(), lowest);
        if top_on_screen != top {
            scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            cx.notify();
        }
        Some(Bounds::new(
            point(list.left(), top_on_screen),
            size(list.size.width, row_height),
        ))
    }

    /// The menu of the conflicted `path`: take a side, or mark it resolved.
    fn open_conflict_menu(
        &mut self,
        path: String,
        anchor: MenuAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ui::components::menu::{self, MenuEntry, MenuItem};

        let busy = self.busy;
        let view = cx.entity();
        let item =
            |label: SharedString, icon: IconName, how: Resolve| {
                let view = view.clone();
                let path = path.clone();
                MenuEntry::Item(MenuItem::new(label).icon(icon).disabled(busy).action(
                    move |_, cx| {
                        view.update(cx, |view, cx| view.resolve_conflict(path.clone(), how, cx));
                    },
                ))
            };
        let mut entries = Vec::new();
        if self.operation != Operation::None {
            let editor_view = view.clone();
            let editor_path = path.clone();
            entries.push(MenuEntry::Item(
                MenuItem::new(ui::t!("changes.editor.open_menu"))
                    .icon(IconName::Merge)
                    .disabled(busy)
                    .action(move |window, cx| {
                        editor_view.update(cx, |view, cx| {
                            view.open_conflict_editor(editor_path.clone(), window, cx);
                        });
                    }),
            ));
            entries.push(MenuEntry::Separator);
        }
        entries.extend(vec![
            item(
                ui::t!(
                    "changes.conflict.take",
                    branch = self.side_label(ConflictSide::Ours)
                ),
                IconName::Check,
                Resolve::Take(ConflictSide::Ours),
            ),
            item(
                ui::t!(
                    "changes.conflict.take",
                    branch = self.side_label(ConflictSide::Theirs)
                ),
                IconName::Check,
                Resolve::Take(ConflictSide::Theirs),
            ),
            MenuEntry::Separator,
            item(
                ui::t!("changes.conflict.mark_resolved"),
                IconName::Plus,
                Resolve::MarkResolved,
            ),
        ]);
        match anchor {
            MenuAnchor::Pointer(position) => menu::open_context_menu(position, entries, window, cx),
            MenuAnchor::Bounds(bounds) => menu::open_dropdown(bounds, entries, window, cx),
        };
    }

    /// The operation banner of a merge or squash in progress.
    fn render_merge_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let merge = self.merge.as_ref()?;
        let squash = self.squashing();
        let left = self.conflicted_count();
        let head = self.head_label();
        let busy = self.busy;
        let view = cx.entity();
        // A squash message does not name the branch, so it has no branch title.
        let title = match &merge.branch {
            _ if squash => ui::t!("changes.squash.title_unknown", head = head),
            Some(branch) => ui::t!("changes.merge.title", branch = branch, head = head),
            None => ui::t!("changes.merge.title_unknown", head = head),
        };
        let abort_label = if squash {
            ui::t!("changes.squash.abort")
        } else {
            ui::t!("changes.merge.abort")
        };
        let commit_label = if squash {
            ui::t!("changes.squash.commit")
        } else {
            ui::t!("changes.merge.commit")
        };
        let kind = merge_banner_kind(left);
        let actions = if self.confirming_abort {
            let keep_view = view.clone();
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::danger("merge-abort-confirm")
                        .size(ButtonSize::Small)
                        .label(abort_label.clone())
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.abort_merge(cx));
                        }),
                )
                .child(
                    Button::new("merge-abort-keep")
                        .size(ButtonSize::Small)
                        .label(ui::t!("changes.merge.keep"))
                        .focus_handle(self.keep_focus.clone())
                        .on_click(move |_, _, cx| {
                            keep_view.update(cx, |view, cx| {
                                view.confirming_abort = false;
                                cx.notify();
                            });
                        }),
                )
        } else {
            let abort_view = view.clone();
            let can = can_commit(!squash, false, self.staged_count(), left) && !busy;
            let mut commit = Button::primary("merge-commit")
                .size(ButtonSize::Small)
                .label(commit_label)
                .disabled(!can);
            if left > 0 {
                commit = commit.tooltip(ui::t!("changes.merge.resolve_first"));
            }
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::danger("merge-abort")
                        .size(ButtonSize::Small)
                        .label(abort_label)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            abort_view.update(cx, |view, cx| {
                                view.confirming_abort = true;
                                // Safe choice first: Enter / Space keep merging.
                                window.focus(&view.keep_focus, cx);
                                cx.notify();
                            });
                        }),
                )
                .child(commit.on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| view.commit(window, cx));
                }))
        };
        let detail = if self.confirming_abort {
            match &merge.branch {
                _ if squash => ui::t!("changes.squash.abort_confirm", head = head),
                Some(branch) => {
                    ui::t!("changes.merge.abort_confirm", branch = branch, head = head)
                }
                None => ui::t!("changes.merge.abort_confirm_unknown", head = head),
            }
        } else if left == 0 {
            if squash {
                ui::t!("changes.squash.resolved")
            } else {
                ui::t!("changes.merge.resolved")
            }
        } else {
            ui::i18n::t_count("changes.merge.left", left as u64, &[])
        };
        Some(
            div()
                .w_full()
                .flex_none()
                .debug_selector(|| "merge-banner".to_string())
                .child(
                    Banner::new(kind, title)
                        .body(detail)
                        .flat()
                        .trailing(actions),
                )
                .into_any_element(),
        )
    }

    /// A merge (not a squash) is stopped: its commit needs nothing newly staged.
    /// A squash commits like a plain commit, from what the squash staged.
    fn merging(&self) -> bool {
        self.merge.is_some() && !self.squashing()
    }

    /// A `--squash` merge is stopped: the changes are staged, there is no
    /// `MERGE_HEAD` and the commit has a single parent.
    fn squashing(&self) -> bool {
        self.operation == Operation::Squash
    }

    /// Commits the index, or amends HEAD, from the commit box.
    pub(crate) fn commit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_maybe_push(false, window, cx);
    }

    /// Commits and asks the shell to push the branch once the commit lands.
    fn commit_and_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_maybe_push(true, window, cx);
    }

    fn commit_maybe_push(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let message = self.message.read(cx).text().trim_end().to_string();
        if message.trim().is_empty() {
            toast::show(
                ToastKind::Warn,
                ui::t!("changes.commit.message_required"),
                window,
                cx,
            );
            return;
        }
        let staged = self.staged_count();
        let amend = self.amend;
        if !can_commit(self.merging(), amend, staged, self.conflicted_count()) {
            return;
        }
        let branch = self.head_label();
        let notice = if let Some(merge) = self.merge.as_ref().filter(|_| !self.squashing()) {
            match &merge.branch {
                Some(merged) => {
                    ui::t!("changes.notice.merged", branch = merged, head = branch).to_string()
                }
                None => ui::t!("changes.notice.merge_finished").to_string(),
            }
        } else if amend {
            ui::t!("changes.notice.amended").to_string()
        } else {
            ui::i18n::t_count(
                "changes.notice.committed",
                staged as u64,
                &[("branch", &branch)],
            )
            .to_string()
        };
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                log::warn!("cannot commit: {error}");
                return;
            }
        };
        self.busy = true;
        let path = self.path.clone();
        let need_message = self.merge.is_none();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &path).map_err(|error| error.to_string())?;
                    repo.commit(&message, amend)
                        .map_err(|error| error.to_string())?;
                    let snapshot = read_snapshot(&repo, need_message)?;
                    Ok::<_, String>((notice, snapshot))
                })
                .await;
            this.update_in(cx, |view, window, cx| {
                view.finish_commit(result, push, window, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_commit(
        &mut self,
        result: Result<(String, Snapshot), String>,
        push: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        match result {
            Ok((notice, snapshot)) => {
                toast::show(ToastKind::Ok, notice, window, cx);
                self.message.update(cx, |input, cx| input.set_text("", cx));
                self.amend = false;
                self.draft = None;
                let previous = self.selection_path();
                self.apply_status(snapshot, previous, cx);
                cx.emit(ChangesEvent::Committed);
                if push {
                    cx.emit(ChangesEvent::PushAfterCommit);
                }
            }
            Err(error) => {
                toast::show(ToastKind::Error, error, window, cx);
                if self.again {
                    self.refresh_quiet(cx);
                }
                cx.notify();
            }
        }
    }

    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        if self.refocus {
            self.refocus = false;
            window.focus(&self.focus, cx);
        }
        // A list emptied while it holds the focus gives it up: the selection has
        // moved to another group, and the row keys would act on it.
        let emptied = SIDES.into_iter().any(|side| {
            self.file_list(side).focus.is_focused(window)
                && self
                    .status()
                    .is_none_or(|status| files_of(status, side).is_empty())
        });
        if emptied {
            window.focus(&self.focus, cx);
        }
        let pane_width = (f32::from(window.viewport_size().width) - FILES_WIDTH - 560.).max(320.);
        div()
            .size_full()
            .flex()
            .flex_col()
            .debug_selector(|| "changes-view".to_string())
            .key_context("changes")
            .track_focus(&self.focus)
            // While the conflict editor covers the lists, their keys do nothing.
            .on_action(cx.listener(|view, _: &CommitChanges, window, cx| {
                if view.editor.is_none() {
                    view.commit(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &StageSelected, _, cx| {
                if view.editor.is_none() {
                    view.stage_selected(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &DiscardSelected, _, cx| {
                if view.editor.is_none() {
                    view.ask_discard_selected(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &OpenConflictMenu, window, cx| {
                if view.editor.is_none() {
                    view.open_selected_conflict_menu(window, cx);
                }
            }))
            // Esc in the abort confirm is "Keep merging"; otherwise it goes on.
            .on_action(cx.listener(|view, _: &Cancel, _, cx| {
                if view.confirming_abort {
                    view.confirming_abort = false;
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|view, _: &SelectNext, _, cx| {
                view.step_selection(1, cx);
            }))
            .on_action(cx.listener(|view, _: &SelectPrev, _, cx| {
                view.step_selection(-1, cx);
            }))
            .children(self.render_merge_banner(cx))
            .map(
                |this| match self.editor.as_ref().map(|(editor, _)| editor.clone()) {
                    // The editor takes the whole centre area, commit box included.
                    Some(editor) => this.child(div().flex_1().min_h_0().w_full().child(editor)),
                    None => this
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .flex()
                                .child(self.render_files(cx))
                                .child(self.render_diff(pane_width, colors, cx)),
                        )
                        .child(self.render_commit_box(cx)),
                },
            )
    }

    /// The primary "Resolve…" button of a conflicted file's diff pane.
    fn resolve_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let conflicted = self
            .selection
            .is_some_and(|selection| selection.side == Side::Conflicted);
        if !conflicted || self.operation == Operation::None || self.git.is_err() {
            return None;
        }
        let view = cx.entity();
        Some(
            Button::primary("resolve-conflict")
                .size(ButtonSize::Small)
                .label(ui::t!("changes.editor.open_button"))
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| {
                        view.open_selected_conflict_editor(window, cx);
                    });
                }),
        )
    }

    fn render_files(&mut self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let view = cx.entity();
        let confirm = self.confirming_discard.and_then(|selection| {
            self.file(selection)
                .map(|file| (selection, file.path.clone()))
        });
        let mut panel = div()
            .w(px(FILES_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_start()
            .border_r_1()
            .border_color(colors.border);
        if let Some((selection, path)) = confirm {
            let discard_view = view.clone();
            let cancel_view = view.clone();
            panel = panel.child(
                div()
                    .w_full()
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .bg(colors.surface)
                    .border_b_1()
                    .border_color(colors.border)
                    .text_size(FS_SM)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(ui::t!("changes.discard.confirm", path = path)),
                    )
                    .child(
                        Button::danger("confirm-discard")
                            .size(ButtonSize::Small)
                            .label(ui::t!("changes.discard.button"))
                            .on_click(move |_, _, cx| {
                                discard_view.update(cx, |view, cx| {
                                    view.discard(selection.side, selection.index, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("cancel-discard")
                            .size(ButtonSize::Small)
                            .label(ui::t!("changes.discard.cancel"))
                            .on_click(move |_, _, cx| {
                                cancel_view.update(cx, |view, cx| {
                                    view.confirming_discard = None;
                                    cx.notify();
                                });
                            }),
                    ),
            );
        }

        // Empty lists while loading or failed; one refcount bump when loaded.
        let status = match &self.state {
            StatusState::Loaded(status) => status.clone(),
            _ => Arc::default(),
        };
        if !status.conflicted.is_empty() {
            panel = panel.child(self.render_group(
                Side::Conflicted,
                ui::t!("changes.group.conflicts"),
                SharedString::default(),
                status.clone(),
                cx,
            ));
        }
        panel
            .child(self.render_group(
                Side::Unstaged,
                ui::t!("changes.group.unstaged"),
                ui::t!("changes.group.unstaged_empty"),
                status.clone(),
                cx,
            ))
            .child(self.render_group(
                Side::Staged,
                ui::t!("changes.group.staged"),
                ui::t!("changes.group.staged_empty"),
                status,
                cx,
            ))
    }

    /// The rows of one group in `range`, for the virtualised list.
    fn render_group_rows(
        &mut self,
        side: Side,
        files: &[WorkingFile],
        tips: &RowTips,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let busy = self.busy;
        let view = cx.entity();
        let conflict_button_bounds = self.conflict_button_bounds.clone();
        // A row that is not drawn now must not leave its bounds behind.
        if side == Side::Conflicted {
            conflict_button_bounds.borrow_mut().clear();
        }
        let side_name = side_id(side);
        let mut rows = Vec::with_capacity(range.len());
        for (index, file) in files.iter().enumerate().skip(range.start).take(range.len()) {
            let selected = self.selection == Some(Selection { side, index });
            let status = status_letter(file);
            let path = file.path.clone();
            let mut row = FileRow::new(format!("changes-{side_name}-{index}"), status, path)
                .added(file.added)
                .deleted(file.deleted)
                .selected(selected);
            let select_view = view.clone();
            let stage_view = view.clone();
            let discard_view = view.clone();
            let stage_icon = if side == Side::Unstaged {
                IconName::Plus
            } else {
                IconName::Minus
            };
            if side == Side::Conflicted {
                let menu_view = view.clone();
                let path = file.path.clone();
                let button_bounds = conflict_button_bounds.clone();
                let slot = conflict_button_bounds.clone();
                row = row.action(
                    div()
                        .relative()
                        .child(
                            Button::ghost(format!("resolve-{index}"))
                                .size(ButtonSize::Xs)
                                // No tooltip: it would stay on top of the menu this opens.
                                .label("…")
                                .disabled(busy)
                                .on_click(move |_, window, cx| {
                                    let path = path.clone();
                                    // Anchored to the button itself, not the mouse.
                                    let anchor = button_bounds.borrow().get(&index).copied();
                                    menu_view.update(cx, |view, cx| {
                                        view.select(Side::Conflicted, index, cx);
                                        let anchor = anchor_or_pointer(anchor, window);
                                        view.open_conflict_menu(path, anchor, window, cx);
                                    });
                                }),
                        )
                        .child(bounds_probe(slot, index)),
                );
            } else {
                row = row.action(
                    Button::ghost(format!("stage-{side:?}-{index}"))
                        .size(ButtonSize::Xs)
                        .icon_only(stage_icon)
                        .tooltip(tips.stage.clone())
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            stage_view.update(cx, |view, cx| view.stage_file(side, index, cx));
                        }),
                );
            }
            if side == Side::Unstaged {
                row = row.action(
                    Button::ghost(format!("discard-{side:?}-{index}"))
                        .size(ButtonSize::Xs)
                        .icon_only(IconName::Undo)
                        .tooltip(tips.discard.clone())
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            let confirm = cx
                                .try_global::<crate::AppSettings>()
                                .map(|state| state.settings.confirm_discard)
                                .unwrap_or(true);
                            discard_view.update(cx, |view, cx| {
                                if confirm {
                                    view.confirming_discard = Some(Selection { side, index });
                                    cx.notify();
                                } else {
                                    view.discard(side, index, cx);
                                }
                            });
                        }),
                );
            }
            let debug_id = format!("changes-{side_name}-{index}");
            let menu_view = view.clone();
            let menu_path = file.path.clone();
            rows.push(
                // A uniform_list does not stretch its items: the full-width
                // wrapper holds the row and its side margins.
                div()
                    .w_full()
                    .debug_selector(move || debug_id.clone())
                    .key_context(row_context(side))
                    .when(side == Side::Conflicted, |this| {
                        this.on_mouse_down(
                            MouseButton::Right,
                            move |event: &MouseDownEvent, window, cx| {
                                let position = event.position;
                                let path = menu_path.clone();
                                menu_view.update(cx, |view, cx| {
                                    view.select(Side::Conflicted, index, cx);
                                    view.open_conflict_menu(
                                        path,
                                        MenuAnchor::Pointer(position),
                                        window,
                                        cx,
                                    );
                                });
                            },
                        )
                    })
                    .child(row.on_click(move |_, _, cx| {
                        select_view.update(cx, |view, cx| view.select(side, index, cx));
                    })),
            );
        }
        rows
    }

    /// One group: its header and the virtualised list of its files.
    fn render_group(
        &mut self,
        side: Side,
        title: SharedString,
        empty: SharedString,
        status: Arc<WorkingStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = cx.theme().colors;
        let busy = self.busy;
        let has_conflicts = self.conflicted_count() > 0;
        let all_view = cx.entity();
        let all_label = match side {
            Side::Unstaged | Side::Conflicted => ui::t!("changes.group.stage_all"),
            Side::Staged => ui::t!("changes.group.unstage_all"),
        };
        let count = files_of(&status, side).len();
        let list = self.file_list(side);
        let (scroll, list_focus) = (list.scroll.clone(), list.focus.clone());
        let root_focus = self.focus.clone();
        let body = if count == 0 {
            // A list that was emptied, also by a reload, starts at the top again.
            scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), px(0.)));
            div()
                .px(px(16.))
                .py(px(10.))
                .text_size(FS_SM)
                .text_color(colors.muted)
                .child(empty)
        } else {
            let tips = RowTips::new(side, cx);
            let rows = uniform_list(
                SharedString::from(format!("changes-scroll-{side:?}")),
                count,
                cx.processor(move |view, range, _, cx| {
                    view.render_group_rows(side, files_of(&status, side), &tips, range, cx)
                }),
            )
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .w_full();
            div()
                .size_full()
                .flex()
                .child(rows)
                .child(Scrollbar::uniform(
                    SharedString::from(format!("changes-scroll-{side:?}-bar")),
                    scroll,
                ))
        };
        let conflicts = side == Side::Conflicted;
        let stage_all = Button::new(format!("stage-all-{side:?}"))
            .size(ButtonSize::Small)
            .label(all_label)
            .disabled(busy || count == 0)
            .on_click(move |_, _, cx| {
                all_view.update(cx, |view, cx| view.stage_all(side, cx));
            });
        // The conflicts group keeps its natural height (up to a few rows, then
        // it scrolls) so the two lists below stay visible.
        let conflicts_height = px(34. + count.min(6) as f32 * f32::from(cx.theme().row_height));
        div()
            .w_full()
            .when(conflicts, |this| this.flex_none().h(conflicts_height))
            .when(!conflicts, |this| this.flex_1().min_h_0())
            .flex()
            .flex_col()
            .when(
                side == Side::Staged || (side == Side::Unstaged && has_conflicts),
                |this| this.border_t_1().border_color(colors.border),
            )
            .child(
                div()
                    .w_full()
                    .h(px(34.))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .bg(colors.surface)
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(CountPill::new(count.to_string()))
                    .child(div().flex_1())
                    .when(!conflicts, |this| this.child(stage_all)),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&list_focus)
                    .key_context(row_context(side))
                    // A click beside the rows focuses the view, as it did
                    // before the list could hold the focus.
                    .on_any_mouse_down(move |_, window, cx| {
                        if !window.default_prevented() {
                            window.focus(&root_focus, cx);
                            window.prevent_default();
                        }
                    })
                    .child(body),
            )
    }

    fn render_diff(&mut self, pane_width: f32, colors: ThemeColors, cx: &mut Context<Self>) -> Div {
        let selection = self.selection;
        let path = selection
            .and_then(|selection| self.file(selection))
            .map(|file| match &file.old_path {
                Some(old) => format!("{} ← {old}", file.path),
                None => file.path.clone(),
            });
        let hunks = self
            .diff_data()
            .map(|data| data.diff.hunks.len())
            .unwrap_or(0);
        let layout = self.layout;
        let view = cx.entity();
        let mut toolbar = div()
            .h(px(34.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(colors.border);
        toolbar = toolbar.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(FONT_MONO)
                .text_size(FS_SM)
                .text_color(colors.text)
                .child(path.unwrap_or_default()),
        );
        if let Some(selection) = selection {
            let label = match selection.side {
                Side::Conflicted => ui::t!("changes.conflict.label"),
                side => {
                    let side = match side {
                        Side::Unstaged => ui::t!("changes.side.unstaged"),
                        _ => ui::t!("changes.side.staged"),
                    };
                    ui::i18n::t_count("changes.diff.side_hunks", hunks as u64, &[("side", &side)])
                }
            };
            toolbar = toolbar.child(
                div()
                    .flex_none()
                    .text_size(FS_SM)
                    .text_color(colors.muted)
                    .child(label),
            );
        }
        toolbar = toolbar.child(
            Segmented::new("changes-layout")
                .small()
                .item(
                    SegmentItem::new(ui::t!("changes.layout.unified"))
                        .with_icon(IconName::Unified)
                        .id("changes-unified"),
                )
                .item(
                    SegmentItem::new(ui::t!("changes.layout.split"))
                        .with_icon(IconName::Split)
                        .id("changes-split"),
                )
                .selected(if layout == DiffLayout::Split { 1 } else { 0 })
                .on_select(move |index, _, cx| {
                    let layout = if index == 1 {
                        DiffLayout::Split
                    } else {
                        DiffLayout::Unified
                    };
                    view.update(cx, |view, cx| view.set_layout(layout, cx));
                }),
        );

        let body = match &self.diff {
            DiffState::Empty => diff_note(ui::t!("changes.diff.select_file"), colors),
            DiffState::Loading => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(12.))
                .child(Skeleton::new("changes-diff-skeleton-1", px(320.)))
                .child(Skeleton::new("changes-diff-skeleton-2", px(260.)))
                .child(Skeleton::new("changes-diff-skeleton-3", px(290.))),
            DiffState::Failed(message) => div()
                .flex_1()
                .min_h_0()
                .p(px(12.))
                .text_color(colors.error)
                .child(SelectableText::new(
                    gpui::ElementId::Name("changes-diff-error".into()),
                    message.clone(),
                )),
            DiffState::Conflict(data) => {
                let resolve = self.resolve_button(cx);
                if data.binary {
                    diff_note(ui::t!("changes.diff.binary"), colors)
                        .flex_col()
                        .gap(px(12.))
                        .children(resolve)
                } else if data.missing {
                    diff_note(ui::t!("changes.conflict.no_file"), colors)
                        .flex_col()
                        .gap(px(12.))
                        .children(resolve)
                } else {
                    let row_width = conflict_width(self.mono_cell, data.columns, pane_width);
                    let data = data.clone();
                    let list = uniform_list(
                        "changes-conflict",
                        data.lines.len(),
                        cx.processor(move |view, range, window, cx| {
                            view.render_conflict_rows(data.clone(), range, row_width, window, cx)
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex_none()
                                .px(px(16.))
                                .py(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .text_size(FS_SM)
                                .text_color(colors.muted)
                                .border_b_1()
                                .border_color(colors.border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(ui::t!("changes.conflict.note")),
                                )
                                .children(resolve),
                        )
                        .child(div().flex_1().min_h_0().flex().child(list).child(
                            Scrollbar::uniform("changes-diff-bar", self.diff_scroll.clone()),
                        ))
                }
            }
            DiffState::Loaded(data) => {
                if data.diff.binary {
                    diff_note(ui::t!("changes.diff.binary"), colors)
                } else if data.rows.is_empty() {
                    diff_note(ui::t!("changes.diff.no_changes"), colors)
                } else if layout == DiffLayout::Split {
                    let row_width = split_width(pane_width);
                    let data = data.clone();
                    let list = uniform_list(
                        "changes-diff",
                        data.split_rows.len(),
                        cx.processor(move |view, range, window, cx| {
                            view.render_split_rows(data.clone(), range, row_width, window, cx)
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(list)
                        .child(Scrollbar::uniform(
                            "changes-diff-bar",
                            self.diff_scroll.clone(),
                        ))
                } else {
                    let row_width = diff_width(self.mono_cell, data.columns, pane_width);
                    let data = data.clone();
                    let list = uniform_list(
                        "changes-diff",
                        data.rows.len(),
                        cx.processor(move |view, range, window, cx| {
                            view.render_unified_rows(data.clone(), range, row_width, window, cx)
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(list)
                        .child(Scrollbar::uniform(
                            "changes-diff-bar",
                            self.diff_scroll.clone(),
                        ))
                }
            }
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .text_size(cx.theme().mono_font_size)
            .child(toolbar)
            .child(body)
    }

    fn render_unified_rows(
        &mut self,
        data: Arc<ChangesDiff>,
        range: std::ops::Range<usize>,
        row_width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let pane_width = px(f32::from(row_width));
        let show_numbers = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.diff_line_numbers)
            .unwrap_or(true);
        let selection = self.selection;
        let staged = selection.is_some_and(|selection| selection.side.staged());
        let can_pick = selection.is_some_and(|selection| self.can_pick(selection));
        let hunk_button_allowed = selection.is_some_and(|selection| {
            self.file(selection).is_some_and(|file| {
                matches!(
                    file.kind,
                    ChangeKind::Added | ChangeKind::Modified | ChangeKind::Deleted
                ) && !(selection.side == Side::Staged && file.kind == ChangeKind::Added)
            })
        });
        range
            .filter_map(|index| {
                let row = data.rows.get(index)?;
                let row = row.clone();
                match row.kind {
                    RowKind::Hunk => {
                        let hunk = row.hunk.unwrap_or(0);
                        let picked = self.picked_in(hunk);
                        let label = match (picked, staged) {
                            (0, false) => ui::t!("changes.hunk.stage"),
                            (0, true) => ui::t!("changes.hunk.unstage"),
                            (n, false) => {
                                ui::i18n::t_count("changes.hunk.stage_lines", n as u64, &[])
                            }
                            (n, true) => {
                                ui::i18n::t_count("changes.hunk.unstage_lines", n as u64, &[])
                            }
                        };
                        let stage_view = cx.entity();
                        let button = Button::new(format!("changes-hunk-{hunk}"))
                            .size(ButtonSize::Small)
                            .label(label)
                            .disabled(self.busy || !hunk_button_allowed)
                            .on_click(move |_, _, cx| {
                                stage_view.update(cx, |view, cx| view.stage_hunk(hunk, cx));
                            });
                        Some(
                            div()
                                .id(SharedString::from(format!("changes-hunk-row-{index}")))
                                .h(px(DIFF_ROW))
                                .w(pane_width)
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .pl(px(8.))
                                .pr(px(6.))
                                .bg(colors.diff_hunk_bg)
                                .text_size(FS_SM)
                                .text_color(colors.muted)
                                .child(div().flex_1().min_w_0().truncate().child(row.text.clone()))
                                .child(button)
                                .into_any_element(),
                        )
                    }
                    RowKind::Note => Some(
                        div()
                            .h(px(DIFF_ROW))
                            .w(row_width)
                            .flex_none()
                            .flex()
                            .items_center()
                            .px(px(8.))
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .child(row.text.clone())
                            .into_any_element(),
                    ),
                    RowKind::Context | RowKind::Added | RowKind::Removed => {
                        let (old_background, new_background, line_background, strong) =
                            match row.kind {
                                RowKind::Added => (
                                    None,
                                    Some(colors.diff_add_bg),
                                    Some(colors.diff_add_bg),
                                    colors.diff_add_strong,
                                ),
                                RowKind::Removed => (
                                    Some(colors.diff_del_bg),
                                    None,
                                    Some(colors.diff_del_bg),
                                    colors.diff_del_strong,
                                ),
                                _ => (None, None, None, colors.diff_add_strong),
                            };
                        let picked = row
                            .line
                            .zip(row.hunk)
                            .is_some_and(|(line, hunk)| self.picked.contains(&(hunk, line)));
                        let target = row
                            .line
                            .zip(row.hunk)
                            .filter(|_| matches!(row.kind, RowKind::Added | RowKind::Removed));
                        let pick_view = cx.entity();
                        let gutter = div()
                            .id(SharedString::from(format!("changes-gutter-{index}")))
                            .flex()
                            .flex_none()
                            .h_full()
                            .when(can_pick && target.is_some(), |this| this.cursor_pointer())
                            .on_click(move |event, _, cx| {
                                let Some((line, hunk)) = target else {
                                    return;
                                };
                                let shift = event.modifiers().shift;
                                pick_view.update(cx, |view, cx| {
                                    view.toggle_pick(hunk, line, shift, cx);
                                });
                            })
                            .when(show_numbers, |this| {
                                this.child(diff_gutter(row.old_line, old_background, colors))
                                    .child(diff_gutter(row.new_line, new_background, colors))
                            });
                        let mut element = div()
                            .id(SharedString::from(format!("changes-row-{index}")))
                            .relative()
                            .h(px(DIFF_ROW))
                            .w(row_width)
                            .flex_none()
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .child(gutter)
                            .child(diff_marker(row.kind, line_background, colors));
                        if picked {
                            element = element.child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(0.))
                                    .w(px(3.))
                                    .h_full()
                                    .bg(colors.accent),
                            );
                        }
                        Some(
                            element
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .pl(px(6.))
                                        .pr(px(6.))
                                        .when_some(line_background, |this, background| {
                                            this.bg(background)
                                        })
                                        .text_color(colors.text)
                                        .child(emphasized_text(
                                            &row.text,
                                            &row.emphasis,
                                            strong,
                                            colors,
                                        )),
                                )
                                .into_any_element(),
                        )
                    }
                }
            })
            .collect()
    }

    /// Rows of a conflicted file: line number, then the text, with the marker
    /// lines tinted as a warning and the two sides like removed / added lines.
    fn render_conflict_rows(
        &mut self,
        data: Arc<ConflictFile>,
        range: std::ops::Range<usize>,
        row_width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        range
            .filter_map(|index| {
                let line = data.lines.get(index)?;
                let (background, color, weight) = match line.kind {
                    ConflictKind::Marker => (
                        Some(colors.warning.opacity(0.18)),
                        colors.warning,
                        FontWeight::SEMIBOLD,
                    ),
                    ConflictKind::Ours => {
                        (Some(colors.diff_del_bg), colors.text, FontWeight::NORMAL)
                    }
                    ConflictKind::Theirs => {
                        (Some(colors.diff_add_bg), colors.text, FontWeight::NORMAL)
                    }
                    ConflictKind::Plain => (None, colors.text, FontWeight::NORMAL),
                };
                Some(
                    div()
                        .id(SharedString::from(format!("changes-conflict-row-{index}")))
                        .h(px(DIFF_ROW))
                        .w(row_width)
                        .flex_none()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .child(diff_gutter(Some(index as u32 + 1), None, colors))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .items_center()
                                .px(px(6.))
                                .when_some(background, |this, background| this.bg(background))
                                .text_color(color)
                                .font_weight(weight)
                                .child(line.text.clone()),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_split_rows(
        &mut self,
        data: Arc<ChangesDiff>,
        range: std::ops::Range<usize>,
        row_width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let show_numbers = cx
            .try_global::<crate::AppSettings>()
            .map(|state| state.settings.diff_line_numbers)
            .unwrap_or(true);
        let gutters = if show_numbers { 2. * DIFF_GUTTER } else { 0. };
        let half = px(((f32::from(row_width) - gutters) / 2.).max(0.));
        range
            .filter_map(|index| {
                let row = data.split_rows.get(index)?;
                Some(split_row(row, index, row_width, half, colors, show_numbers))
            })
            .collect()
    }

    fn render_commit_box(&mut self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let text = self.message.read(cx).text().to_string();
        let (subject, longest_body) = message_counters(&text);
        let head = self.status().and_then(|status| status.head.clone());
        let branch = self.head_label();
        let staged = self.staged_count();
        let busy = self.busy;
        let merging = self.merging();
        let commit_label = if merging {
            ui::t!("changes.merge.commit")
        } else if self.amend {
            ui::t!("changes.commit.amend")
        } else {
            ui::i18n::t_count(
                "changes.commit.button",
                staged as u64,
                &[("branch", &branch)],
            )
        };
        let can_commit = !busy
            && !commit_label.is_empty()
            && can_commit(merging, self.amend, staged, self.conflicted_count());
        let commit_view = cx.entity();
        let amend_view = cx.entity();
        let switch = Switch::new("amend-switch")
            .label(ui::t!("changes.commit.amend_switch"))
            .checked(self.amend)
            .disabled(busy || head.is_none() || self.merge.is_some())
            .on_toggle(move |checked, _, cx| {
                amend_view.update(cx, |view, cx| view.set_amend(checked, cx));
            });
        let help = match &head {
            Some(head) => ui::t!("changes.commit.amend_help", short = head.short),
            None => ui::t!("changes.commit.amend_none"),
        };
        let guide_50 = 10. + SUBJECT_LIMIT as f32 * f32::from(self.mono_cell);
        let guide_72 = 10. + BODY_LIMIT as f32 * f32::from(self.mono_cell);
        let counter = |value: usize, limit: usize, label: SharedString| {
            div()
                .text_size(FS_XS)
                .text_color(if value > limit {
                    colors.warning
                } else {
                    colors.muted
                })
                .child(format!("{label} {value} / {limit}"))
        };
        div()
            .w_full()
            .flex_none()
            .border_t_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .p(px(12.))
            .flex()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .mb(px(4.))
                            .child(ui::t!("changes.commit.message_help")),
                    )
                    .child(
                        div()
                            .relative()
                            .child(self.message.clone())
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .bottom(px(1.))
                                    .left(px(guide_50))
                                    .w(px(1.))
                                    .bg(colors.border_strong)
                                    .opacity(0.7),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .bottom(px(1.))
                                    .left(px(guide_72))
                                    .w(px(1.))
                                    .bg(colors.border_strong),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(counter(
                                subject,
                                SUBJECT_LIMIT,
                                ui::t!("changes.commit.subject"),
                            ))
                            .child(counter(
                                longest_body,
                                BODY_LIMIT,
                                ui::t!("changes.commit.longest_body"),
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(FS_XS)
                                    .text_color(colors.muted)
                                    .child(ui::t!(
                                        "changes.commit.hint",
                                        key = ui::kbd::platform_label("Ctrl+Enter")
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .w(px(260.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(switch)
                            .child(div().text_size(FS_XS).text_color(colors.muted).child(help)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child({
                                let commit_view = commit_view.clone();
                                Button::primary("commit-button")
                                    .label(commit_label)
                                    .disabled(!can_commit)
                                    .on_click(move |_, window, cx| {
                                        commit_view.update(cx, |view, cx| view.commit(window, cx));
                                    })
                            })
                            .child({
                                let commit_view = commit_view.clone();
                                Button::new("commit-push-button")
                                    .label(ui::t!("changes.commit.commit_and_push"))
                                    .disabled(!can_commit)
                                    .on_click(move |_, window, cx| {
                                        commit_view.update(cx, |view, cx| {
                                            view.commit_and_push(window, cx)
                                        });
                                    })
                            }),
                    ),
            )
    }
}

impl Render for ChangesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render(window, cx)
    }
}

impl EventEmitter<ChangesEvent> for ChangesView {}

/// Binds Ctrl+Enter for the commit box. Called once at startup.
pub fn bind_keys(cx: &mut App, settings: &crate::settings::Settings) {
    let key = settings
        .keybindings
        .get("commit")
        .filter(|keys| !keys.is_empty())
        .cloned()
        .unwrap_or_else(|| "secondary-enter".to_owned());
    let keys = |id: &str, default: &str| {
        settings
            .keybindings
            .get(id)
            .filter(|keys| !keys.is_empty())
            .cloned()
            .unwrap_or_else(|| default.to_owned())
    };
    // The file-row keys live in their own context: it is active on a row and
    // its buttons only, so Space still types in the message editor and a
    // focused button keeps its own Space.
    let file = Some("changes-file && !ui-button");
    cx.bind_keys([
        key_binding(cx, &key, CommitChanges, None),
        key_binding(cx, &keys("stage", "space"), StageSelected, file),
        key_binding(
            cx,
            &keys("discard", "secondary-shift-z"),
            DiscardSelected,
            file,
        ),
    ]);
    // A conflicted row has no stage/discard keys; its resolve menu opens on
    // Enter, the Menu key and Shift+F10 (not on a focused button inside it).
    let conflict = Some("changes-conflict && !ui-button");
    cx.bind_keys([
        key_binding(cx, "enter", OpenConflictMenu, conflict),
        key_binding(cx, "menu", OpenConflictMenu, conflict),
        key_binding(cx, "shift-f10", OpenConflictMenu, conflict),
    ]);
    conflict_editor::bind_keys(cx);
}

actions!(
    gitwarp,
    [
        CommitChanges,
        StageSelected,
        DiscardSelected,
        OpenConflictMenu
    ]
);

/// Reads one file's diff and flattens it into rows off the UI thread.
fn read_diff(
    git: Arc<Git>,
    root: &Path,
    file: &WorkingFile,
    staged: bool,
    options: git_core::DiffOptions,
    word_highlight: bool,
) -> Result<ChangesDiff, String> {
    let repo = Repo::open(git, root).map_err(|error| error.to_string())?;
    let diff = if staged {
        repo.staged_diff_with(&file.path, file.old_path.as_deref(), options)
            .map_err(|error| error.to_string())?
    } else if file.untracked {
        repo.untracked_diff(&file.path)
            .map_err(|error| error.to_string())?
    } else {
        repo.unstaged_diff_with(&file.path, file.old_path.as_deref(), options)
            .map_err(|error| error.to_string())?
    };
    let rows = build_rows_with(&diff.hunks, word_highlight);
    let split_rows = build_split_rows(&rows);
    let columns = max_columns(&rows);
    Ok(ChangesDiff {
        diff,
        rows,
        split_rows,
        columns,
    })
}

/// The lists top to bottom, as the arrow keys walk them.
const SIDES: [Side; 3] = [Side::Conflicted, Side::Unstaged, Side::Staged];

/// Where `path` is listed, looking at `preferred` first (a file can move to
/// another list, e.g. when it is staged).
fn locate(status: &WorkingStatus, preferred: Side, path: &str) -> Option<Selection> {
    let others = SIDES.into_iter().filter(|other| *other != preferred);
    std::iter::once(preferred).chain(others).find_map(|side| {
        files_of(status, side)
            .iter()
            .position(|file| file.path == path)
            .map(|index| Selection { side, index })
    })
}

fn files_of(status: &WorkingStatus, side: Side) -> &[WorkingFile] {
    match side {
        Side::Conflicted => &status.conflicted,
        Side::Unstaged => &status.unstaged,
        Side::Staged => &status.staged,
    }
}

fn side_id(side: Side) -> &'static str {
    match side {
        Side::Conflicted => "conflicted",
        Side::Unstaged => "unstaged",
        Side::Staged => "staged",
    }
}

/// Whether the commit button is live. A merge commit is valid with nothing
/// newly staged (the merge result is in the index already) but never while a
/// path is unmerged, and a merge cannot be amended into.
fn can_commit(merging: bool, amend: bool, staged: usize, conflicts: usize) -> bool {
    if conflicts > 0 {
        return false;
    }
    if merging {
        return !amend;
    }
    amend || staged > 0
}

/// A merge banner is a warning while conflicts remain, plain info after.
fn merge_banner_kind(conflicts: usize) -> BannerKind {
    if conflicts > 0 {
        BannerKind::Warn
    } else {
        BannerKind::Info
    }
}

/// Reads the status and, while a merge is stopped, its branch and (only when
/// `need_message`) its prepared message, which only the first status of a
/// merge puts into the commit box.
fn read_snapshot(repo: &Repo, need_message: bool) -> Result<Snapshot, String> {
    let status = repo.working_status().map_err(|error| error.to_string())?;
    let operation = repo.operation().map_err(|error| error.to_string())?;
    let merge = match operation {
        Operation::Merge | Operation::Squash => {
            // A missing or odd message only costs the branch name / the prefill.
            let (branch, message) = if need_message {
                repo.merge_info(operation).unwrap_or_default()
            } else if operation == Operation::Merge {
                (repo.merge_heading().ok().flatten(), None)
            } else {
                (None, None)
            };
            Some(MergeInfo { branch, message })
        }
        _ => None,
    };
    Ok(Snapshot {
        status,
        merge,
        operation,
    })
}

/// Reads the work-tree file of a conflicted path off the UI thread.
fn read_conflict(git: Arc<Git>, root: &Path, path: &str) -> Result<ConflictFile, String> {
    let repo = Repo::open(git, root).map_err(|error| error.to_string())?;
    let text = match repo.worktree_file(path) {
        Ok(WorktreeFile::Text(text)) => text,
        Ok(WorktreeFile::Binary) => {
            return Ok(ConflictFile {
                binary: true,
                ..ConflictFile::default()
            })
        }
        Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ConflictFile {
                missing: true,
                ..ConflictFile::default()
            })
        }
        Err(error) => return Err(error.to_string()),
    };
    let lines = conflict_lines(text.lines.iter().map(String::as_str));
    let columns = lines
        .iter()
        .map(|line| line.text.chars().count())
        .max()
        .unwrap_or(0);
    Ok(ConflictFile {
        lines,
        columns,
        ..ConflictFile::default()
    })
}

/// Classifies the lines of a file with conflict markers. A `=======` outside
/// a `<<<<<<<` block is ordinary text; the diff3 base block (`|||||||` to
/// `=======`) is left plain.
fn conflict_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<ConflictLine> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Outside,
        Ours,
        Base,
        Theirs,
    }
    let is_marker = |line: &str, marker: &str| {
        line.strip_prefix(marker)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
    };
    let mut state = State::Outside;
    lines
        .into_iter()
        .map(|line| {
            let kind = if is_marker(line, "<<<<<<<") && state == State::Outside {
                state = State::Ours;
                ConflictKind::Marker
            } else if is_marker(line, "|||||||") && state == State::Ours {
                state = State::Base;
                ConflictKind::Marker
            } else if is_marker(line, "=======") && matches!(state, State::Ours | State::Base) {
                state = State::Theirs;
                ConflictKind::Marker
            } else if is_marker(line, ">>>>>>>") && state == State::Theirs {
                state = State::Outside;
                ConflictKind::Marker
            } else {
                match state {
                    State::Ours => ConflictKind::Ours,
                    State::Theirs => ConflictKind::Theirs,
                    State::Outside | State::Base => ConflictKind::Plain,
                }
            };
            ConflictLine {
                text: line.to_string().into(),
                kind,
            }
        })
        .collect()
}

fn conflict_width(cell: Pixels, columns: usize, pane: f32) -> Pixels {
    let text = columns as f32 * f32::from(cell) + 24.;
    px((DIFF_GUTTER + text).max(pane))
}

/// The glyph a working-tree file shows: untracked and conflicted files keep
/// git's own letters instead of the change kind.
fn status_letter(file: &WorkingFile) -> char {
    if file.untracked {
        '?'
    } else {
        file.kind.letter()
    }
}

/// Changed paths of the work tree, grouped the way the sidebar's view nav
/// shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChangeCounts {
    /// Added and untracked paths.
    pub added: usize,
    /// Modified, renamed, copied, type-changed and conflicted paths.
    pub modified: usize,
    pub deleted: usize,
}

impl ChangeCounts {
    pub fn is_empty(self) -> bool {
        self.added == 0 && self.modified == 0 && self.deleted == 0
    }
}

#[cfg(test)]
thread_local! {
    static COUNT_COMPUTATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Calls of [`change_counts`] on this thread so far.
#[cfg(test)]
pub(crate) fn count_computations() -> usize {
    COUNT_COMPUTATIONS.get()
}

/// Counts the unique changed paths in `status`: a path on both sides of the
/// index counts once, with the unstaged kind when the two differ. `None`
/// (status loading or failed) counts nothing.
fn change_counts(status: Option<&WorkingStatus>) -> ChangeCounts {
    #[cfg(test)]
    COUNT_COMPUTATIONS.set(COUNT_COMPUTATIONS.get() + 1);
    let Some(status) = status else {
        return ChangeCounts::default();
    };
    // The index is the older state of a path; the work tree overrides it.
    let mut files: HashMap<&str, &WorkingFile> = HashMap::new();
    for file in &status.staged {
        files.insert(file.path.as_str(), file);
    }
    for file in &status.unstaged {
        files.insert(file.path.as_str(), file);
    }
    for file in &status.conflicted {
        files.insert(file.path.as_str(), file);
    }
    let mut counts = ChangeCounts::default();
    for file in files.values() {
        if file.untracked || file.kind == ChangeKind::Added {
            counts.added += 1;
        } else if file.kind == ChangeKind::Deleted {
            counts.deleted += 1;
        } else {
            counts.modified += 1;
        }
    }
    counts
}

/// The subject length and the longest body line, for the counters.
fn message_counters(text: &str) -> (usize, usize) {
    let mut lines = text.split('\n');
    let subject = lines.next().unwrap_or("").chars().count();
    let body = lines.map(|line| line.chars().count()).max().unwrap_or(0);
    (subject, body)
}

/// A muted, centred note for a pane with nothing to paint.
fn diff_note(text: SharedString, colors: ThemeColors) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child(text)
}

fn diff_width(cell: Pixels, columns: usize, pane: f32) -> Pixels {
    let text = columns as f32 * f32::from(cell) + 24.;
    px((DIFF_GUTTER * 2. + DIFF_MARKER + text).max(pane))
}

fn split_width(pane: f32) -> Pixels {
    // Two equal halves that fill the pane whatever the content width; each
    // half clips its own lines (design: `.sbs { overflow: hidden }`).
    px(pane)
}

/// One 44 px line-number gutter.
fn diff_gutter(line: Option<u32>, background: Option<Hsla>, colors: ThemeColors) -> Div {
    div()
        .w(px(DIFF_GUTTER))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .justify_end()
        .pr(px(6.))
        .when_some(background, |this, background| this.bg(background))
        .text_color(colors.muted)
        .child(line.map(|line| line.to_string()).unwrap_or_default())
}

/// The 16 px `+` / `−` marker column.
fn diff_marker(kind: RowKind, background: Option<Hsla>, colors: ThemeColors) -> Div {
    let (marker, color) = match kind {
        RowKind::Added => ('+', colors.success),
        RowKind::Removed => ('−', colors.error),
        _ => (' ', colors.muted),
    };
    div()
        .w(px(DIFF_MARKER))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .when_some(background, |this, background| this.bg(background))
        .text_color(color)
        .child(marker.to_string())
}

/// Text with the changed words drawn on their stronger background.
fn emphasized_text(
    text: &str,
    emphasis: &[std::ops::Range<usize>],
    strong: Hsla,
    colors: ThemeColors,
) -> StyledText {
    if emphasis.is_empty() {
        return StyledText::new(SharedString::from(text.to_owned()));
    }
    let font = gpui::font(FONT_MONO);
    let mut runs = Vec::new();
    let mut position = 0;
    let push = |runs: &mut Vec<TextRun>, len: usize, background: Option<Hsla>| {
        if len == 0 {
            return;
        }
        runs.push(TextRun {
            len,
            font: font.clone(),
            color: colors.text,
            background_color: background,
            underline: None,
            strikethrough: None,
        });
    };
    for range in emphasis {
        let start = range.start.min(text.len());
        let end = range.end.min(text.len());
        if start > position {
            push(&mut runs, start - position, None);
        }
        push(&mut runs, end.saturating_sub(start), Some(strong));
        position = end;
    }
    if position < text.len() {
        push(&mut runs, text.len() - position, None);
    }
    if runs.is_empty() {
        return StyledText::new(SharedString::from(text.to_owned()));
    }
    StyledText::new(SharedString::from(text.to_owned())).with_runs(runs)
}

/// One side-by-side row.
fn split_row(
    row: &SplitRow,
    index: usize,
    width: Pixels,
    half: Pixels,
    colors: ThemeColors,
    show_numbers: bool,
) -> AnyElement {
    let base = div()
        .id(SharedString::from(format!("changes-split-row-{index}")))
        .h(px(DIFF_ROW))
        .w(width)
        .flex_none()
        .flex()
        .items_center()
        .whitespace_nowrap();
    match row {
        SplitRow::Header(text) => base
            .px(px(8.))
            .bg(colors.diff_hunk_bg)
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(text.clone())
            .into_any_element(),
        SplitRow::Note(text) => base
            .px(px(8.))
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(text.clone())
            .into_any_element(),
        SplitRow::Pair { old, new } => {
            let mut base = base;
            if show_numbers {
                base = base.child(split_gutter(old.as_ref(), colors));
            }
            base = base.child(split_content(old.as_ref(), half, colors));
            if show_numbers {
                base = base.child(
                    split_gutter(new.as_ref(), colors)
                        .border_l_1()
                        .border_color(colors.border),
                );
            }
            base.child(split_content(new.as_ref(), half, colors))
                .into_any_element()
        }
    }
}

fn split_gutter(cell: Option<&SplitCell>, colors: ThemeColors) -> Div {
    let background = cell.and_then(|cell| match cell.kind {
        SplitCellKind::Added => Some(colors.diff_add_bg),
        SplitCellKind::Removed => Some(colors.diff_del_bg),
        SplitCellKind::Context => None,
    });
    div()
        .w(px(DIFF_GUTTER))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .justify_end()
        .pr(px(6.))
        .when_some(background, |this, background| this.bg(background))
        .text_color(colors.muted)
        .child(cell.map(|cell| cell.line.to_string()).unwrap_or_default())
}

fn split_content(cell: Option<&SplitCell>, width: Pixels, colors: ThemeColors) -> Div {
    let (background, strong) = match cell.map(|cell| cell.kind) {
        Some(SplitCellKind::Added) => (Some(colors.diff_add_bg), colors.diff_add_strong),
        Some(SplitCellKind::Removed) => (Some(colors.diff_del_bg), colors.diff_del_strong),
        _ => (None, colors.diff_add_strong),
    };
    let content = div()
        .w(width)
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .pl(px(6.))
        .pr(px(6.))
        .overflow_hidden()
        .when_some(background, |this, background| this.bg(background))
        .text_color(colors.text);
    match cell {
        Some(cell) => content.child(emphasized_text(&cell.text, &cell.emphasis, strong, colors)),
        None => content.bg(colors.hover),
    }
}

#[cfg(test)]
mod tests;
