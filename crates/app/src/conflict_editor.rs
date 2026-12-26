//! The conflict editor: resolves one conflicted file chunk by chunk.
//!
//! The two sides (and optionally the base) sit side by side over one shared
//! vertical scroll; every conflict is a boxed region with a "Use these lines"
//! checkbox per side. The result pane below is rebuilt from the picks; a
//! conflict region of it can be edited by hand (`ConflictResolution::Custom`):
//! the region's rows are then reserved blank and a `TextArea` is laid over them.
//!
//! This file is the view; the pure model (rows, result lines, pick toggling)
//! is in `model`.

mod model;

use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    actions, canvas, div, px, relative, uniform_list, AnyElement, App, AppContext, Bounds, Context,
    Div, ElementId, Entity, EventEmitter, FocusHandle, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, Render, ScrollStrategy, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window,
};

use git_core::{
    ConflictGuard, ConflictKind, ConflictResolution, ConflictSide, Git, Repo, SaveOutcome,
};
use ui::actions::{key_binding, Cancel};
use ui::components::menu::{self, MenuEntry, MenuItem};
use ui::components::toast::{self, ToastKind};
use ui::metrics::{FONT_MONO, FS_LG, FS_SM, FS_XS, R_SM};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{
    Button, ButtonSize, Checkbox, Chip, ChipKind, Icon, IconName, Scrollbar, Skeleton, Switch,
    TextArea, TextAreaEvent, Tooltip,
};

use model::{
    can_save, edit_rows, has_custom, is_dirty, is_picked, is_unresolved, pick_order, step_focus,
    take_all, unresolved_count, ResultLine, Row, RowKind, SaveState, TextState, Whole,
};

/// Height of every row of both lists (a `uniform_list` needs one height; the
/// design's 22 px code rows would clip the checkbox rows).
const ROW: f32 = 24.;
const GUTTER: f32 = 44.;
const BASE_WIDTH: f32 = 260.;

// ───────────────────────────── view state ─────────────────────────────

enum Load {
    Loading,
    Failed(String),
    Text(Box<TextState>),
    Whole {
        kind: Whole,
        choice: Option<ConflictSide>,
    },
}

/// Where a confirmed "discard your picks" goes (or, for `TakeAll`, a confirmed
/// "replace your edits too"; for `ReplaceDisk`, a confirmed save).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Leave {
    Close,
    File(String),
    TakeAll(ConflictSide),
    /// "Replace the changes on disk?": the file changed after the merge
    /// wrote it, and saving replaces those changes.
    ReplaceDisk,
}

/// The open text area of a hand-edited result region.
struct EditArea {
    index: usize,
    area: Entity<TextArea>,
    _subscription: Subscription,
}

/// What reaches the repository on save.
enum Job {
    /// The resolved text and the state of the conflict it was made from.
    Content(String, ConflictGuard),
    Take(ConflictSide),
}

/// What the editor tells the Changes view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EditorEvent {
    /// Back / cancel: return to the file lists.
    Close,
    /// The resolution of the open file was written and staged.
    Saved,
    /// Something changed under the editor: re-read the status.
    Refresh,
}

actions!(
    gitwarp,
    [
        PrevConflict,
        NextConflict,
        PickOurs,
        PickTheirs,
        SaveResolution,
        EditResult
    ]
);

/// Binds the editor's keys. Called once at startup.
pub fn bind_keys(cx: &mut App) {
    let editor = Some("conflict-editor");
    let outside_text_area = Some("conflict-editor && !TextArea");
    cx.bind_keys([
        // Not inside the edit text area: its keys are for the text.
        key_binding(cx, "alt-up", PrevConflict, outside_text_area),
        key_binding(cx, "alt-down", NextConflict, outside_text_area),
        key_binding(cx, "alt-1", PickOurs, outside_text_area),
        key_binding(cx, "alt-2", PickTheirs, outside_text_area),
        key_binding(cx, "secondary-s", SaveResolution, editor),
        key_binding(cx, "f2", EditResult, editor),
        // Enter belongs to the focused button / checkbox / text area when
        // there is one; only the editor itself takes it as "edit the result".
        key_binding(
            cx,
            "enter",
            EditResult,
            Some("conflict-editor && !ui-button && !ui-checkbox && !ui-switch && !TextArea"),
        ),
    ]);
}

pub(crate) struct ConflictEditor {
    git: Arc<Git>,
    root: PathBuf,
    /// The conflicted paths, in list order, and the open one.
    files: Vec<String>,
    path: String,
    ours_label: String,
    theirs_label: String,
    load: Load,
    generation: u64,
    show_base: bool,
    confirm: Option<Leave>,
    /// The result region being edited by hand, if any.
    edit: Option<EditArea>,
    /// A save is running (or its status refresh is pending).
    saving: SaveState,
    /// The user agreed to replace the changes made on disk after the merge.
    replace_confirmed: bool,
    focus: FocusHandle,
    needs_focus: bool,
    top_scroll: UniformListScrollHandle,
    result_scroll: UniformListScrollHandle,
    more_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl EventEmitter<EditorEvent> for ConflictEditor {}

impl ConflictEditor {
    pub(crate) fn new(
        git: Arc<Git>,
        root: PathBuf,
        files: Vec<String>,
        path: String,
        ours_label: String,
        theirs_label: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor = Self {
            git,
            root,
            files,
            path,
            ours_label,
            theirs_label,
            load: Load::Loading,
            generation: 0,
            show_base: false,
            confirm: None,
            edit: None,
            saving: SaveState::Idle,
            replace_confirmed: false,
            focus: cx.focus_handle().tab_stop(true),
            needs_focus: true,
            top_scroll: UniformListScrollHandle::new(),
            result_scroll: UniformListScrollHandle::new(),
            more_bounds: Rc::default(),
        };
        editor.start_load(cx);
        editor
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &str {
        &self.path
    }

    /// `(conflicts, still unresolved)` of a loaded text conflict.
    #[cfg(test)]
    pub(crate) fn counts(&self) -> Option<(usize, usize)> {
        match &self.load {
            Load::Text(state) => Some((
                state.resolutions.len(),
                unresolved_count(&state.resolutions),
            )),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn resolution(&self, index: usize) -> Option<&ConflictResolution> {
        match &self.load {
            Load::Text(state) => state.resolutions.get(index),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn confirming(&self) -> bool {
        self.confirm.is_some()
    }

    /// Whether the open text conflict shows the "changed after the merge"
    /// warning.
    #[cfg(test)]
    pub(crate) fn changed_after_merge(&self) -> bool {
        matches!(&self.load, Load::Text(state) if state.conflict.guard.changed_after_merge)
    }

    /// Answers the pending confirm with its destructive button.
    #[cfg(test)]
    pub(crate) fn accept_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(leave) = self.confirm.clone() {
            self.leave(leave, cx);
        }
    }

    /// The conflict whose result region has the text area open.
    #[cfg(test)]
    pub(crate) fn editing(&self) -> Option<usize> {
        self.edit.as_ref().map(|edit| edit.index)
    }

    /// The text area of the region being edited.
    #[cfg(test)]
    pub(crate) fn edit_area(&self) -> Option<Entity<TextArea>> {
        self.edit.as_ref().map(|edit| edit.area.clone())
    }

    fn side_label(&self, side: ConflictSide) -> &str {
        match side {
            ConflictSide::Ours => &self.ours_label,
            ConflictSide::Theirs => &self.theirs_label,
        }
    }

    /// Loads the conflict of the open file off the main thread.
    fn start_load(&mut self, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.load = Load::Loading;
        self.replace_confirmed = false;
        self.edit = None;
        self.top_scroll = UniformListScrollHandle::new();
        self.result_scroll = UniformListScrollHandle::new();
        let (git, root, path) = (self.git.clone(), self.root.clone(), self.path.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &root).map_err(|error| error.to_string())?;
                    repo.conflict(&path).map_err(|error| error.to_string())
                })
                .await;
            this.update(cx, |editor, cx| editor.set_loaded(generation, result, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn set_loaded(
        &mut self,
        generation: u64,
        result: Result<ConflictKind, String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let whole = |kind| Load::Whole { kind, choice: None };
        self.load = match result {
            Ok(ConflictKind::Text(conflict)) => {
                Load::Text(Box::new(TextState::new(conflict, self.show_base)))
            }
            Ok(ConflictKind::Binary) => whole(Whole::Binary),
            Ok(ConflictKind::NotText) => whole(Whole::NotText),
            Ok(ConflictKind::Symlink) => whole(Whole::Symlink),
            Ok(ConflictKind::Submodule) => whole(Whole::Submodule),
            Ok(ConflictKind::DeletedByUs) => whole(Whole::DeletedByUs),
            Ok(ConflictKind::DeletedByThem) => whole(Whole::DeletedByThem),
            Ok(ConflictKind::AddedByUs) => whole(Whole::AddedByUs),
            Ok(ConflictKind::AddedByThem) => whole(Whole::AddedByThem),
            Ok(ConflictKind::DeletedByBoth) => whole(Whole::DeletedByBoth),
            Err(error) => Load::Failed(error),
        };
        cx.notify();
    }

    /// Takes the fresh status of the Changes view: the conflicted paths and
    /// the side labels. When the open file is no longer conflicted (it was
    /// saved, or resolved elsewhere) moves on to the next conflicted file.
    /// Returns `false` when none is left and the editor should close.
    pub(crate) fn sync(
        &mut self,
        files: Vec<String>,
        ours_label: String,
        theirs_label: String,
        cx: &mut Context<Self>,
    ) -> bool {
        self.ours_label = ours_label;
        self.theirs_label = theirs_label;
        self.saving = self.saving.status_arrived();
        if files.is_empty() {
            return false;
        }
        if files.contains(&self.path) {
            self.files = files;
            cx.notify();
            return true;
        }
        // The next file after the old position that is still conflicted,
        // else the first one left.
        let old_at = self.files.iter().position(|f| *f == self.path);
        let next = old_at
            .and_then(|at| {
                self.files[at + 1..]
                    .iter()
                    .find(|file| files.contains(file))
            })
            .unwrap_or(&files[0])
            .clone();
        self.files = files;
        self.open_file(next, cx);
        true
    }

    fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        self.path = path;
        self.confirm = None;
        self.needs_focus = true;
        self.start_load(cx);
    }

    // ── state queries ──

    fn dirty(&self) -> bool {
        match &self.load {
            Load::Text(state) => is_dirty(&state.resolutions),
            Load::Whole { choice, .. } => choice.is_some(),
            _ => false,
        }
    }

    pub(crate) fn can_save(&self) -> bool {
        !self.saving.is_busy()
            && match &self.load {
                Load::Text(state) => can_save(&state.resolutions),
                Load::Whole { choice, .. } => choice.is_some(),
                _ => false,
            }
    }

    fn file_position(&self) -> Option<usize> {
        self.files.iter().position(|file| *file == self.path)
    }

    // ── actions ──

    pub(crate) fn toggle_pick(&mut self, index: usize, side: ConflictSide, cx: &mut Context<Self>) {
        if let Load::Text(state) = &mut self.load {
            state.focused = Some(index);
            // A hand edit keeps its text until "Reset to picks".
            if !state.is_custom(index) {
                state.toggle(index, side);
                self.close_edit_of(index);
            }
            cx.notify();
        }
    }

    /// Drops the open text area when it belongs to conflict `index` (its
    /// text would no longer match the region).
    fn close_edit_of(&mut self, index: usize) {
        if self.edit.as_ref().is_some_and(|edit| edit.index == index) {
            self.stop_edit();
        }
    }

    fn toggle_focused(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        if let Load::Text(state) = &self.load {
            if let Some(index) = state.focused {
                self.toggle_pick(index, side, cx);
            }
        }
    }

    fn swap_pick(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Load::Text(state) = &mut self.load {
            state.swap(index);
            self.close_edit_of(index);
            cx.notify();
        }
    }

    /// The footer's "Take {branch} for all": asks first when it would replace
    /// hand edits.
    pub(crate) fn request_take_all(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        let custom = matches!(&self.load, Load::Text(state) if has_custom(&state.resolutions));
        if custom {
            self.confirm = Some(Leave::TakeAll(side));
            cx.notify();
        } else {
            self.take_all(side, cx);
        }
    }

    fn take_all(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        if let Load::Text(state) = &mut self.load {
            let count = state.resolutions.len();
            state.set_all(take_all(count, side));
            self.edit = None;
            self.needs_focus = true;
            cx.notify();
        }
    }

    // ── hand edit of the result ──

    /// Opens the text area over the result region of conflict `index`,
    /// prefilled with what the region holds now, and focuses it.
    fn start_edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving.is_busy() {
            return;
        }
        if let Some(edit) = &self.edit {
            if edit.index == index {
                let handle = edit.area.read(cx).focus_handle().clone();
                window.focus(&handle, cx);
                return;
            }
        }
        let Load::Text(state) = &mut self.load else {
            return;
        };
        if index >= state.resolutions.len() {
            return;
        }
        let text = state.edit_text(index);
        let rows = edit_rows(&text);
        let placeholder = ui::t!("changes.editor.edit_placeholder");
        let area = cx.new(|cx| {
            let mut area = TextArea::new(window, cx);
            area.set_text(text, cx);
            area.set_placeholder(placeholder, cx);
            area.set_height(px(rows as f32 * ROW), cx);
            area
        });
        let subscription = cx.subscribe(&area, move |editor, area, event: &TextAreaEvent, cx| {
            let TextAreaEvent::Changed(text) = event;
            editor.edit_changed(index, text.clone(), &area, cx);
        });
        state.focused = Some(index);
        state.set_editing(Some((index, rows)));
        if let Some(row) = state.result_heads.get(index) {
            self.result_scroll
                .scroll_to_item_strict(*row, ScrollStrategy::Top);
        }
        let handle = area.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        self.edit = Some(EditArea {
            index,
            area,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// F2 / Enter: edits the focused conflict's result.
    fn edit_focused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = match &self.load {
            Load::Text(state) => state.focused,
            _ => None,
        };
        if let Some(index) = focused {
            self.start_edit(index, window, cx);
        }
    }

    /// The text area of conflict `index` changed: the region becomes (or stops
    /// being) a hand edit, and its reserved rows follow the text height.
    fn edit_changed(
        &mut self,
        index: usize,
        text: String,
        area: &Entity<TextArea>,
        cx: &mut Context<Self>,
    ) {
        let rows = edit_rows(&text);
        if let Load::Text(state) = &mut self.load {
            state.apply_edit(index, text, rows);
        }
        area.update(cx, |area, cx| area.set_height(px(rows as f32 * ROW), cx));
        cx.notify();
    }

    /// Closes the text area; the region keeps what was typed. The editor
    /// takes the focus back on the next frame.
    fn stop_edit(&mut self) {
        if self.edit.take().is_some() {
            if let Load::Text(state) = &mut self.load {
                state.set_editing(None);
            }
            self.needs_focus = true;
        }
    }

    /// "Reset to picks": the conflict goes back to the picks it had before it
    /// was edited by hand.
    pub(crate) fn reset_picks(&mut self, index: usize, cx: &mut Context<Self>) {
        self.close_edit_of(index);
        if let Load::Text(state) = &mut self.load {
            state.focused = Some(index);
            state.reset(index);
        }
        cx.notify();
    }

    fn choose(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        if let Load::Whole { choice, .. } = &mut self.load {
            *choice = Some(side);
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn focused(&self) -> Option<usize> {
        match &self.load {
            Load::Text(state) => state.focused,
            _ => None,
        }
    }

    fn focus_conflict(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Load::Text(state) = &mut self.load {
            if state.focused != Some(index) {
                state.focused = Some(index);
                cx.notify();
            }
        }
    }

    /// Alt+↑ / Alt+↓: focuses the neighbouring conflict and scrolls it into
    /// view in both panes.
    fn step_conflict(&mut self, delta: isize, cx: &mut Context<Self>) {
        // Moving on leaves the text area (its region keeps what was typed).
        self.stop_edit();
        let Load::Text(state) = &mut self.load else {
            return;
        };
        let Some(index) = step_focus(state.focused, state.resolutions.len(), delta) else {
            return;
        };
        state.focused = Some(index);
        if let Some(row) = state.head_rows.get(index) {
            self.top_scroll
                .scroll_to_item_strict(*row, ScrollStrategy::Top);
        }
        if let Some(row) = state.result_heads.get(index) {
            self.result_scroll
                .scroll_to_item_strict(*row, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn set_show_base(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_base = show;
        if let Load::Text(state) = &mut self.load {
            state.rebuild_rows(show);
        }
        cx.notify();
    }

    /// Leaves for `leave`, asking first when picks would be lost.
    fn request_leave(&mut self, leave: Leave, cx: &mut Context<Self>) {
        if self.saving.is_busy() {
            return;
        }
        if self.dirty() {
            self.confirm = Some(leave);
            cx.notify();
        } else {
            self.leave(leave, cx);
        }
    }

    fn leave(&mut self, leave: Leave, cx: &mut Context<Self>) {
        match leave {
            Leave::Close => cx.emit(EditorEvent::Close),
            Leave::File(path) => self.open_file(path, cx),
            Leave::TakeAll(side) => {
                self.confirm = None;
                self.take_all(side, cx);
            }
            Leave::ReplaceDisk => {
                self.confirm = None;
                self.replace_confirmed = true;
                self.save(cx);
            }
        }
    }

    fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(at) = self.file_position() else {
            return;
        };
        let next = at as isize + delta;
        if let Some(path) = usize::try_from(next).ok().and_then(|ix| self.files.get(ix)) {
            let path = path.clone();
            self.request_leave(Leave::File(path), cx);
        }
    }

    /// Esc / Cancel: stops editing by hand, else dismisses the confirm, else leaves.
    pub(crate) fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.edit.is_some() {
            // Esc in the text area only stops the editing.
            self.stop_edit();
            cx.notify();
        } else if self.confirm.is_some() {
            self.confirm = None;
            cx.notify();
        } else {
            self.request_leave(Leave::Close, cx);
        }
    }

    pub(crate) fn save(&mut self, cx: &mut Context<Self>) {
        if !self.can_save() {
            return;
        }
        let job = match &self.load {
            Load::Text(state) => match state.conflict.render(&state.resolutions) {
                Some(content) => {
                    // The file on disk is not what the merge wrote: saving
                    // replaces whatever it holds, so ask once.
                    if state.conflict.guard.changed_after_merge && !self.replace_confirmed {
                        self.confirm = Some(Leave::ReplaceDisk);
                        cx.notify();
                        return;
                    }
                    Job::Content(content, state.conflict.guard.clone())
                }
                None => return,
            },
            Load::Whole {
                choice: Some(side), ..
            } => Job::Take(*side),
            _ => return,
        };
        self.start_job(job, cx);
    }

    /// The whole-file take of a file that failed to load.
    fn take_whole(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        if !self.saving.is_busy() {
            self.start_job(Job::Take(side), cx);
        }
    }

    fn start_job(&mut self, job: Job, cx: &mut Context<Self>) {
        self.saving = SaveState::Running;
        cx.notify();
        let (git, root, path) = (self.git.clone(), self.root.clone(), self.path.clone());
        let notice = ui::t!("changes.editor.resolved", path = path).to_string();
        let changed_on_disk = ui::t!("changes.editor.changed_on_disk", path = path).to_string();
        let not_same = ui::t!("changes.editor.not_same_conflict", path = path).to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(git, &root).map_err(|error| error.to_string())?;
                    match job {
                        Job::Content(content, guard) => {
                            repo.save_resolution(&path, &content, &guard)
                        }
                        Job::Take(side) => {
                            repo.resolve_take(&path, side).map(|()| SaveOutcome::Saved)
                        }
                    }
                    .map_err(|error| error.to_string())
                })
                .await;
            this.update_in(cx, |editor, window, cx| {
                editor.finish_job(result, [notice, changed_on_disk, not_same], window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// `notices`: the texts for saved, changed on disk, not the same conflict.
    fn finish_job(
        &mut self,
        result: Result<SaveOutcome, String>,
        notices: [String; 3],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let [saved, changed_on_disk, not_same] = notices;
        match result {
            Ok(outcome @ (SaveOutcome::Saved | SaveOutcome::SavedModeConflict)) => {
                let saved = if outcome == SaveOutcome::SavedModeConflict {
                    format!("{saved}. {}", ui::t!("changes.editor.mode_kept"))
                } else {
                    saved
                };
                toast::show(ToastKind::Ok, saved, window, cx);
                // The editor waits for the Changes view's status read (it ends
                // in `sync`, or in `status_failed`), so the file cannot be
                // saved twice meanwhile.
                self.saving = SaveState::SavedWaiting;
                cx.emit(EditorEvent::Saved);
            }
            Ok(outcome) => {
                // Nothing was written: show what is there now.
                self.saving = SaveState::Idle;
                let message = match outcome {
                    SaveOutcome::WorkTreeChanged => changed_on_disk,
                    _ => not_same,
                };
                toast::show(ToastKind::Error, message, window, cx);
                self.confirm = None;
                self.replace_confirmed = false;
                self.start_load(cx);
                cx.emit(EditorEvent::Refresh);
            }
            Err(error) => {
                self.saving = SaveState::Idle;
                toast::show(ToastKind::Error, error, window, cx);
                cx.notify();
            }
        }
    }

    /// The status read that follows a save failed: stops waiting for it.
    pub(crate) fn status_failed(&mut self, cx: &mut Context<Self>) {
        let next = self.saving.status_arrived();
        if next != self.saving {
            self.saving = next;
            cx.notify();
        }
    }
}

// ───────────────────────────── view ─────────────────────────────

/// The box drawn around one conflict in every pane.
#[derive(Clone, Copy)]
struct BoxStyle {
    color: Hsla,
    thick: bool,
    top: bool,
    bottom: bool,
}

/// The border colour of conflict `index`'s box, and whether it is thick.
fn box_style(state: &TextState, index: usize, colors: ThemeColors) -> (Hsla, bool) {
    if state.focused == Some(index) {
        (colors.focus, true)
    } else if state.resolutions.get(index).is_none_or(is_unresolved) {
        (colors.warning, false)
    } else {
        (colors.border_strong, false)
    }
}

/// Applies the conflict box (or the plain pane separator) to a cell.
fn boxed<T: Styled>(cell: T, style: Option<BoxStyle>, colors: ThemeColors) -> T {
    let Some(style) = style else {
        return cell.border_r_1().border_color(colors.border);
    };
    let cell = cell.border_color(style.color);
    let cell = if style.thick {
        cell.border_l_2().border_r_2()
    } else {
        cell.border_l_1().border_r_1()
    };
    let cell = match (style.top, style.thick) {
        (true, true) => cell.border_t_2(),
        (true, false) => cell.border_t_1(),
        _ => cell,
    };
    match (style.bottom, style.thick) {
        (true, true) => cell.border_b_2(),
        (true, false) => cell.border_b_1(),
        _ => cell,
    }
}

fn pane_cell() -> Div {
    div().flex_1().min_w_0().h_full().flex().items_center()
}

fn base_cell() -> Div {
    div()
        .w(px(BASE_WIDTH))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
}

/// One code cell: gutter with the line number and the text, or a filler.
fn code_cell(
    shell: Div,
    line: Option<(usize, &str)>,
    tint: Option<Hsla>,
    style: Option<BoxStyle>,
    colors: ThemeColors,
) -> Div {
    let cell = boxed(shell, style, colors).font_family(FONT_MONO);
    match line {
        None => cell
            .child(div().w(px(GUTTER)).flex_none().h_full())
            .child(div().flex_1().h_full().bg(colors.hover)),
        Some((no, text)) => cell
            .child(
                div()
                    .w(px(GUTTER))
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr(px(8.))
                    .when_some(tint, |this, tint| this.bg(tint))
                    .text_color(colors.muted)
                    .child((no + 1).to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when_some(tint, |this, tint| this.bg(tint))
                    .text_color(colors.text)
                    .child(SharedString::from(text.to_owned())),
            ),
    }
}

/// A small clickable icon without a button frame (back, file switcher).
fn icon_tool(
    id: impl Into<ElementId>,
    icon: IconName,
    flipped: bool,
    tooltip: SharedString,
    enabled: bool,
    colors: ThemeColors,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let glyph = Icon::new(icon).size(px(12.)).color(if enabled {
        colors.text
    } else {
        colors.disabled
    });
    let glyph = if flipped { glyph.flipped() } else { glyph };
    let hover = colors.hover;
    div()
        .id(id)
        .w(px(24.))
        .h(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(R_SM)
        .child(glyph)
        .when(enabled, |this| {
            this.cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(move |_, window, cx| on_click(window, cx))
        })
        .tooltip(Tooltip::text(tooltip))
}

/// An invisible canvas filling its parent that records the parent's bounds.
fn bounds_probe(slot: Rc<RefCell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    canvas(
        |bounds, _, _| bounds,
        move |_, bounds, _, _| {
            *slot.borrow_mut() = Some(bounds);
        },
    )
    .absolute()
    .inset_0()
}

impl ConflictEditor {
    fn kind_note(&self, kind: Whole) -> SharedString {
        match kind {
            Whole::Binary => ui::t!("changes.editor.note_binary"),
            Whole::NotText => ui::t!("changes.editor.note_not_text"),
            Whole::Symlink => ui::t!("changes.editor.note_symlink"),
            Whole::Submodule => ui::t!("changes.editor.note_submodule"),
            Whole::DeletedByUs | Whole::DeletedByThem => ui::t!("changes.editor.note_deleted"),
            Whole::AddedByUs | Whole::AddedByThem => ui::t!("changes.editor.note_added"),
            Whole::DeletedByBoth => ui::t!("changes.editor.note_deleted_both"),
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let view = cx.entity();
        let mut bar = div()
            .h(px(40.))
            .flex_none()
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(colors.surface)
            .border_b_1()
            .border_color(colors.border);

        let back_view = view.clone();
        let hover = colors.hover;
        bar = bar.child(
            div()
                .id("cfe-back")
                .h(px(26.))
                .px(px(6.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .rounded(R_SM)
                .text_size(FS_SM)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(move |_, _, cx| {
                    back_view.update(cx, |editor, cx| editor.request_leave(Leave::Close, cx));
                })
                .child(
                    Icon::new(IconName::ChevR)
                        .size(px(12.))
                        .color(colors.muted)
                        .flipped(),
                )
                .child(ui::t!("changes.editor.back")),
        );
        bar = bar.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(FONT_MONO)
                .text_size(FS_SM)
                .child(self.path.clone()),
        );

        if let Load::Text(state) = &self.load {
            let total = state.resolutions.len();
            let left = unresolved_count(&state.resolutions);
            let (left_text, left_color) = if left == 0 {
                (ui::t!("changes.editor.none_left"), colors.success)
            } else {
                (ui::t!("changes.editor.left", n = left), colors.muted)
            };
            bar = bar.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .text_size(FS_SM)
                    .text_color(colors.muted)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.text)
                            .child(ui::i18n::t_count("changes.editor.count", total as u64, &[])),
                    )
                    .child("·")
                    .child(div().text_color(left_color).child(left_text)),
            );
            let (prev_view, next_view) = (view.clone(), view.clone());
            bar = bar
                .child(
                    Button::tool("cfe-prev-conflict")
                        .size(ButtonSize::Small)
                        .icon_only(IconName::Up)
                        .tooltip_kbd(ui::t!("changes.editor.prev_conflict"), "Alt+↑")
                        .disabled(total == 0)
                        .on_click(move |_, _, cx| {
                            prev_view.update(cx, |editor, cx| editor.step_conflict(-1, cx));
                        }),
                )
                .child(
                    Button::tool("cfe-next-conflict")
                        .size(ButtonSize::Small)
                        .icon_only(IconName::Down)
                        .tooltip_kbd(ui::t!("changes.editor.next_conflict"), "Alt+↓")
                        .disabled(total == 0)
                        .on_click(move |_, _, cx| {
                            next_view.update(cx, |editor, cx| editor.step_conflict(1, cx));
                        }),
                );
            let base_view = view.clone();
            bar = bar.child(
                Switch::new("cfe-show-base")
                    .label(ui::t!("changes.editor.show_base"))
                    .checked(self.show_base)
                    .on_toggle(move |checked, _, cx| {
                        base_view.update(cx, |editor, cx| editor.set_show_base(checked, cx));
                    }),
            );
        }

        if let Some(at) = self.file_position() {
            let (prev_view, next_view) = (view.clone(), view);
            let last = self.files.len() - 1;
            bar = bar.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .text_size(FS_SM)
                    .text_color(colors.muted)
                    .child(ui::t!(
                        "changes.editor.file_of",
                        i = at + 1,
                        n = self.files.len()
                    ))
                    .child(icon_tool(
                        "cfe-prev-file",
                        IconName::ChevR,
                        true,
                        ui::t!("changes.editor.prev_file"),
                        at > 0,
                        colors,
                        move |_, cx| {
                            prev_view.update(cx, |editor, cx| editor.step_file(-1, cx));
                        },
                    ))
                    .child(icon_tool(
                        "cfe-next-file",
                        IconName::ChevR,
                        false,
                        ui::t!("changes.editor.next_file"),
                        at < last,
                        colors,
                        move |_, cx| {
                            next_view.update(cx, |editor, cx| editor.step_file(1, cx));
                        },
                    )),
            );
        }
        bar
    }

    /// The warning under the header when the file on disk is not what the
    /// merge wrote (rerere, another editor).
    fn render_disk_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let Load::Text(state) = &self.load else {
            return None;
        };
        if !state.conflict.guard.changed_after_merge {
            return None;
        }
        let colors = cx.theme().colors;
        Some(
            div()
                .id("cfe-disk-banner")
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
                .child(Icon::new(IconName::Warn).color(colors.warning))
                .child(ui::t!("changes.editor.changed_after_merge")),
        )
    }

    fn pane_headers(&self, colors: ThemeColors) -> Div {
        let head = |dot: Hsla, name: String, tag: Option<SharedString>| {
            div()
                .h(px(34.))
                .px(px(12.))
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(colors.surface)
                .border_b_1()
                .border_r_1()
                .border_color(colors.border)
                .text_size(FS_SM)
                .child(div().size(px(8.)).rounded_full().bg(dot).flex_none())
                .child(
                    Icon::new(IconName::Branch)
                        .size(px(12.))
                        .color(colors.muted),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .when_some(tag, |this, tag| {
                    this.child(div().flex_none().text_color(colors.muted).child(tag))
                })
        };
        let mut row = div().w_full().flex_none().flex().child(
            head(
                colors.st_deleted,
                self.ours_label.clone(),
                Some(ui::t!("changes.editor.head_tag")),
            )
            .flex_1()
            .min_w_0(),
        );
        if self.show_base {
            row = row.child(
                head(
                    colors.muted,
                    ui::t!("changes.editor.base").to_string(),
                    None,
                )
                .w(px(BASE_WIDTH))
                .flex_none(),
            );
        }
        row.child(
            head(
                colors.st_added,
                self.theirs_label.clone(),
                Some(ui::t!("changes.editor.incoming_tag")),
            )
            .flex_1()
            .min_w_0()
            .border_r_0(),
        )
    }

    fn render_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Load::Text(state) = &self.load else {
            return Vec::new();
        };
        let colors = cx.theme().colors;
        range
            .filter_map(|ix| {
                let row = state.rows.get(ix)?;
                Some(self.render_row(ix, row, state, colors, cx))
            })
            .collect()
    }

    fn render_row(
        &self,
        ix: usize,
        row: &Row,
        state: &TextState,
        colors: ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let conflict = &state.conflict;
        let view = cx.entity();
        let (index, head, last) = match row.kind {
            RowKind::ConflictHead { index } => (Some(index), true, false),
            RowKind::Conflict { index, last } => (Some(index), false, last),
            _ => (None, false, false),
        };
        let style = index.map(|index| {
            let (color, thick) = box_style(state, index, colors);
            BoxStyle {
                color,
                thick,
                top: head,
                bottom: last,
            }
        });
        let shell = div()
            .id(SharedString::from(format!("cfe-row-{ix}")))
            .w_full()
            .h(px(ROW))
            .flex_none()
            .flex()
            .text_size(cx.theme().mono_font_size)
            .when_some(index, |this, index| {
                this.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |editor, _, _, cx| editor.focus_conflict(index, cx)),
                )
            });

        if let (RowKind::ConflictHead { index }, Some(style)) = (row.kind, style) {
            let resolution = &state.resolutions[index];
            let (_, ours, theirs) = &state.ranges[index];
            let unresolved = is_unresolved(resolution);
            let custom = matches!(resolution, ConflictResolution::Custom(_));
            let side_head = |side: ConflictSide, lines: usize, shell: Div| {
                let view = view.clone();
                let order = pick_order(resolution, side);
                let mut cell = shell
                    .px(px(8.))
                    .gap(px(8.))
                    .bg(colors.surface)
                    .font_family(ui::fonts::ui_font().family.clone())
                    .text_size(FS_SM);
                if side == ConflictSide::Ours {
                    cell = cell.child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::t!("changes.editor.conflict", n = index + 1)),
                    );
                }
                cell = cell
                    .child(
                        Checkbox::new(format!("cfe-pick-{index}-{side:?}"))
                            .label(ui::t!("changes.editor.use_lines"))
                            .checked(is_picked(resolution, side))
                            // A hand edit locks the picks until "Reset to picks".
                            .disabled(custom)
                            .on_toggle(move |_, _, cx| {
                                view.update(cx, |editor, cx| editor.toggle_pick(index, side, cx));
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(colors.muted)
                            .child(ui::i18n::t_count("changes.editor.lines", lines as u64, &[])),
                    );
                if custom && side == ConflictSide::Ours {
                    cell = cell.child(
                        div()
                            .flex_none()
                            .text_color(colors.muted)
                            .child(ui::t!("changes.editor.edited_in_result")),
                    );
                }
                if let Some(order) = order {
                    cell = cell.child(
                        div()
                            .flex_none()
                            .min_w(px(16.))
                            .h(px(16.))
                            .px(px(4.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(colors.accent)
                            .text_color(colors.accent_fg)
                            .text_size(FS_XS)
                            .font_weight(FontWeight::BOLD)
                            .child((order + 1).to_string()),
                    );
                }
                cell
            };
            let mut cells = vec![boxed(
                side_head(ConflictSide::Ours, ours.len(), pane_cell()),
                Some(style),
                colors,
            )];
            if self.show_base {
                let (base, _, _) = &state.ranges[index];
                cells.push(boxed(
                    base_cell()
                        .px(px(8.))
                        .gap(px(8.))
                        .bg(colors.surface)
                        .text_size(FS_SM)
                        .text_color(colors.muted)
                        .child(ui::t!("changes.editor.base"))
                        .child(ui::i18n::t_count(
                            "changes.editor.lines",
                            base.len() as u64,
                            &[],
                        )),
                    Some(style),
                    colors,
                ));
            }
            let mut theirs_cell = side_head(ConflictSide::Theirs, theirs.len(), pane_cell());
            if unresolved {
                theirs_cell = theirs_cell.child(div().flex_1()).child(
                    Chip::new(
                        SharedString::from(format!("cfe-unresolved-{index}")),
                        ui::t!("changes.editor.unresolved"),
                    )
                    .kind(ChipKind::Warn),
                );
            } else if custom {
                let reset_view = view.clone();
                theirs_cell = theirs_cell
                    .child(div().flex_1())
                    .child(Chip::new(
                        SharedString::from(format!("cfe-side-edited-{index}")),
                        ui::t!("changes.editor.edited"),
                    ))
                    .child(
                        Button::ghost(format!("cfe-side-reset-{index}"))
                            .size(ButtonSize::Xs)
                            .label(ui::t!("changes.editor.reset_picks"))
                            .on_click(move |_, _, cx| {
                                reset_view.update(cx, |editor, cx| editor.reset_picks(index, cx));
                            }),
                    );
            }
            cells.push(boxed(theirs_cell, Some(style), colors));
            return shell.children(cells).into_any_element();
        }

        let ours_tint = match row.kind {
            RowKind::Auto(ConflictSide::Ours) | RowKind::Conflict { .. } => {
                Some(colors.diff_del_bg)
            }
            RowKind::Same => Some(colors.diff_hunk_bg),
            _ => None,
        };
        let theirs_tint = match row.kind {
            RowKind::Auto(ConflictSide::Theirs) | RowKind::Conflict { .. } => {
                Some(colors.diff_add_bg)
            }
            RowKind::Same => Some(colors.diff_hunk_bg),
            _ => None,
        };
        let ours_line = row.cells.ours.map(|at| (at, conflict.ours[at].as_str()));
        let theirs_line = row
            .cells
            .theirs
            .map(|at| (at, conflict.theirs[at].as_str()));
        let mut cells = vec![code_cell(pane_cell(), ours_line, ours_tint, style, colors)];
        if self.show_base {
            let base_line = row.cells.base.and_then(|at| {
                conflict
                    .base
                    .as_ref()
                    .and_then(|base| base.get(at))
                    .map(|text| (at, text.as_str()))
            });
            cells.push(code_cell(
                base_cell(),
                base_line,
                Some(colors.hover),
                style,
                colors,
            ));
        }
        cells.push(code_cell(
            pane_cell().border_r_0(),
            theirs_line,
            theirs_tint,
            style,
            colors,
        ));
        shell.children(cells).into_any_element()
    }

    fn render_result_rows(&self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Load::Text(state) = &self.load else {
            return Vec::new();
        };
        let colors = cx.theme().colors;
        let view = cx.entity();
        range
            .filter_map(|ix| {
                let line = state.result.get(ix)?;
                Some(self.render_result_row(ix, line, state, colors, &view, cx))
            })
            .collect()
    }

    fn render_result_row(
        &self,
        ix: usize,
        line: &ResultLine,
        state: &TextState,
        colors: ThemeColors,
        view: &gpui::Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let region = match line {
            ResultLine::Text { region, .. } => *region,
            ResultLine::Head { index }
            | ResultLine::Placeholder { index }
            | ResultLine::Empty { index }
            | ResultLine::EditRow { index, .. } => Some(*index),
            ResultLine::AutoLabel { .. } => None,
        };
        let style = region.map(|index| {
            let (color, thick) = box_style(state, index, colors);
            BoxStyle {
                color,
                thick,
                top: matches!(line, ResultLine::Head { .. }),
                bottom: matches!(
                    line,
                    ResultLine::Placeholder { .. } | ResultLine::Empty { .. }
                ) || matches!(
                    line,
                    ResultLine::Text { last: true, .. } | ResultLine::EditRow { last: true, .. }
                ),
            }
        });
        let shell = div()
            .id(SharedString::from(format!("cfe-result-{ix}")))
            .w_full()
            .h(px(ROW))
            .flex_none()
            .flex()
            .items_center()
            .text_size(cx.theme().mono_font_size);
        // The result has no pane separator: only conflict regions are boxed.
        let shell = match style {
            Some(style) => boxed(shell, Some(style), colors),
            None => shell,
        };
        let shell = shell.when_some(region, |this, index| {
            this.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |editor, _, _, cx| editor.focus_conflict(index, cx)),
            )
        });
        // A click on the body of a region (not its header) edits it by hand.
        let body_of = match line {
            ResultLine::Text { region, .. } => *region,
            ResultLine::Placeholder { index } | ResultLine::Empty { index } => Some(*index),
            _ => None,
        };
        let shell = shell.when_some(body_of, |this, index| {
            this.cursor_text().on_click(
                cx.listener(move |editor, _, window, cx| editor.start_edit(index, window, cx)),
            )
        });
        let gutter = |no: Option<usize>| {
            div()
                .w(px(GUTTER))
                .flex_none()
                .h_full()
                .flex()
                .items_center()
                .justify_end()
                .pr(px(8.))
                .font_family(FONT_MONO)
                .text_color(colors.muted)
                .child(no.map(|no| no.to_string()).unwrap_or_default())
        };
        match line {
            ResultLine::Text { no, source, .. } => shell
                .child(gutter(Some(*no)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(8.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .font_family(FONT_MONO)
                        .text_color(colors.text)
                        .child(SharedString::from(source.text(&state.conflict).to_owned())),
                )
                .into_any_element(),
            ResultLine::AutoLabel { side } => shell
                .pl(px(GUTTER + 8.))
                .text_size(FS_XS)
                .text_color(colors.muted)
                .child(
                    div()
                        .id(SharedString::from(format!("cfe-auto-{ix}")))
                        .tooltip(Tooltip::text(ui::t!(
                            "changes.editor.auto_note",
                            branch = self.side_label(*side)
                        )))
                        .child(ui::t!(
                            "changes.editor.auto",
                            branch = self.side_label(*side)
                        )),
                )
                .into_any_element(),
            ResultLine::Placeholder { .. } => shell
                .bg(colors.warning.opacity(0.12))
                .child(gutter(None))
                .child(
                    div()
                        .px(px(8.))
                        .text_size(FS_SM)
                        .text_color(colors.warning)
                        .child(ui::t!("changes.editor.pick_a_side")),
                )
                .into_any_element(),
            // Blank: the text area is laid over these rows (see `render_text`).
            ResultLine::EditRow { .. } => {
                shell.bg(colors.bg).child(gutter(None)).into_any_element()
            }
            ResultLine::Empty { .. } => shell
                .child(gutter(None))
                .child(
                    div()
                        .px(px(8.))
                        .text_size(FS_SM)
                        .text_color(colors.muted)
                        .child(ui::t!("changes.editor.no_lines")),
                )
                .into_any_element(),
            ResultLine::Head { index } => {
                let index = *index;
                let resolution = &state.resolutions[index];
                let (chip, first): (SharedString, Option<ConflictSide>) = match resolution {
                    ConflictResolution::Picked(sides) if sides.len() == 2 => {
                        (ui::t!("changes.editor.both"), Some(sides[0]))
                    }
                    ConflictResolution::Picked(sides) if sides.len() == 1 => (
                        SharedString::from(self.side_label(sides[0]).to_owned()),
                        None,
                    ),
                    ConflictResolution::Custom(_) => (ui::t!("changes.editor.edited"), None),
                    _ => (ui::t!("changes.editor.unresolved"), None),
                };
                let kind = if is_unresolved(resolution) {
                    ChipKind::Warn
                } else {
                    ChipKind::None
                };
                let swap_view = view.clone();
                let (edit_view, reset_view) = (view.clone(), view.clone());
                let custom = matches!(resolution, ConflictResolution::Custom(_));
                shell
                    .bg(colors.surface)
                    .px(px(12.))
                    .gap(px(8.))
                    .text_size(FS_SM)
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::t!("changes.editor.conflict", n = index + 1)),
                    )
                    .child(
                        Chip::new(SharedString::from(format!("cfe-chip-{index}")), chip).kind(kind),
                    )
                    .when_some(first, |this, first| {
                        this.child(div().flex_none().text_color(colors.muted).child(ui::t!(
                            "changes.editor.first",
                            branch = self.side_label(first)
                        )))
                        .child(
                            Button::ghost(format!("cfe-swap-{index}"))
                                .size(ButtonSize::Xs)
                                .icon_only(IconName::Undo)
                                .tooltip(ui::t!("changes.editor.swap"))
                                .on_click(move |_, _, cx| {
                                    swap_view.update(cx, |editor, cx| editor.swap_pick(index, cx));
                                }),
                        )
                    })
                    .child(div().flex_1())
                    .when(custom, |this| {
                        this.child(
                            Button::ghost(format!("cfe-reset-{index}"))
                                .size(ButtonSize::Xs)
                                .label(ui::t!("changes.editor.reset_picks"))
                                .on_click(move |_, _, cx| {
                                    reset_view
                                        .update(cx, |editor, cx| editor.reset_picks(index, cx));
                                }),
                        )
                    })
                    .child(
                        Button::ghost(format!("cfe-edit-{index}"))
                            .size(ButtonSize::Xs)
                            .icon_only(IconName::Edit)
                            .tooltip_kbd(ui::t!("changes.editor.edit"), "F2")
                            .on_click(move |_, window, cx| {
                                edit_view
                                    .update(cx, |editor, cx| editor.start_edit(index, window, cx));
                            }),
                    )
                    .into_any_element()
            }
        }
    }

    /// The text area over the reserved rows of the region being edited.
    fn render_edit_area(&self, state: &TextState, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.edit.as_ref()?;
        let (_, rows) = state.editing?;
        let first = state
            .result
            .iter()
            .position(|line| matches!(line, ResultLine::EditRow { .. }))?;
        let offset = self.result_scroll.0.borrow().base_handle.offset().y;
        let top = offset + px(first as f32 * ROW);
        Some(
            div()
                .id("cfe-edit-area")
                .absolute()
                .left(px(GUTTER + 2.))
                .right(px(2.))
                .top(top)
                .h(px(rows as f32 * ROW))
                .occlude()
                .on_mouse_down_out(cx.listener(|editor, _, _, cx| {
                    editor.stop_edit();
                    cx.notify();
                }))
                .child(edit.area.clone())
                .into_any_element(),
        )
    }

    /// The side panes and the result pane of a text conflict.
    fn render_text(&self, state: &TextState, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let top = uniform_list(
            "cfe-rows",
            state.rows.len(),
            cx.processor(|editor, range, _, cx| editor.render_rows(range, cx)),
        )
        .track_scroll(&self.top_scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        let result = uniform_list(
            "cfe-result-rows",
            state.result.len(),
            cx.processor(|editor, range, _, cx| editor.render_result_rows(range, cx)),
        )
        .track_scroll(&self.result_scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        let lines = state
            .result
            .iter()
            .filter(|line| matches!(line, ResultLine::Text { .. }))
            .count();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(relative(0.58))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .child(self.pane_headers(colors))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(top)
                            .child(Scrollbar::uniform("cfe-rows-bar", self.top_scroll.clone())),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .border_t_1()
                    .border_color(colors.border_strong)
                    .child(
                        div()
                            .h(px(30.))
                            .flex_none()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .bg(colors.surface)
                            .border_b_1()
                            .border_color(colors.border)
                            .text_size(FS_SM)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(ui::t!("changes.editor.result")),
                            )
                            .child(div().text_color(colors.muted).child(format!(
                                "{} · {}",
                                ui::t!("changes.editor.result_hint"),
                                ui::i18n::t_count("changes.editor.lines", lines as u64, &[])
                            ))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(
                                // The text area of a hand edit is laid over the
                                // rows reserved for it, at the list's scroll offset.
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .child(result)
                                    .children(self.render_edit_area(state, cx)),
                            )
                            .child(Scrollbar::uniform(
                                "cfe-result-bar",
                                self.result_scroll.clone(),
                            )),
                    ),
            )
    }

    /// The centred card of a conflict that only takes a whole side.
    fn render_whole(
        &self,
        kind: Whole,
        choice: Option<ConflictSide>,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = cx.theme().colors;
        let view = cx.entity();
        // The side without the file: its card deletes it.
        let absent_side = kind.absent_side();
        let added = matches!(kind, Whole::AddedByUs | Whole::AddedByThem);
        let title = match kind {
            Whole::DeletedByUs => ui::t!(
                "changes.editor.title_deleted",
                path = self.path,
                branch = self.side_label(ConflictSide::Ours)
            ),
            Whole::DeletedByThem => ui::t!(
                "changes.editor.title_deleted",
                path = self.path,
                branch = self.side_label(ConflictSide::Theirs)
            ),
            Whole::AddedByUs | Whole::AddedByThem => {
                let adder = if kind == Whole::AddedByUs {
                    ConflictSide::Ours
                } else {
                    ConflictSide::Theirs
                };
                ui::t!(
                    "changes.editor.title_added",
                    path = self.path,
                    branch = self.side_label(adder)
                )
            }
            Whole::DeletedByBoth => ui::t!("changes.editor.title_deleted_both", path = self.path),
            _ => ui::t!("changes.editor.title_both", path = self.path),
        };
        let kind_line = |side: ConflictSide| -> SharedString {
            if absent_side == Some(side) || kind == Whole::DeletedByBoth {
                return ui::t!("changes.editor.card_removed");
            }
            match kind {
                Whole::Binary => ui::t!("changes.editor.kind_binary"),
                Whole::NotText => ui::t!("changes.editor.kind_not_text"),
                Whole::Symlink => ui::t!("changes.editor.kind_symlink"),
                Whole::Submodule => ui::t!("changes.editor.kind_submodule"),
                _ => ui::t!("changes.editor.card_kept", branch = self.side_label(side)),
            }
        };
        let card = |side: ConflictSide| {
            let selected = choice == Some(side);
            let branch = self.side_label(side);
            let label = if kind == Whole::DeletedByBoth || (added && absent_side == Some(side)) {
                ui::t!("changes.editor.delete_the_file")
            } else if added {
                ui::t!("changes.editor.keep_the_file")
            } else if absent_side == Some(side) {
                ui::t!("changes.editor.delete_file", branch = branch)
            } else if side == ConflictSide::Ours {
                ui::t!("changes.editor.keep_version", branch = branch)
            } else {
                ui::t!("changes.editor.use_version", branch = branch)
            };
            let view = view.clone();
            let accent = colors.accent;
            div()
                .id(SharedString::from(format!("cfe-card-{side:?}")))
                .flex_1()
                .min_w_0()
                .p(px(14.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .rounded(ui::metrics::R_MD)
                .border_1()
                .border_color(if selected {
                    colors.accent
                } else {
                    colors.border_strong
                })
                .bg(if selected {
                    colors.accent_soft
                } else {
                    colors.surface
                })
                .cursor_pointer()
                .hover(move |style| style.border_color(accent))
                .on_click(move |_, _, cx| {
                    view.update(cx, |editor, cx| editor.choose(side, cx));
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(
                            div()
                                .size(px(14.))
                                .flex_none()
                                .rounded_full()
                                .border_1()
                                .border_color(if selected {
                                    colors.accent
                                } else {
                                    colors.border_strong
                                })
                                .bg(colors.bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(selected, |this| {
                                    this.child(div().size(px(6.)).rounded_full().bg(colors.accent))
                                }),
                        )
                        .child(label),
                )
                .child(
                    div()
                        .text_size(FS_SM)
                        .text_color(colors.muted)
                        .child(kind_line(side)),
                )
        };
        // Deleted by both: only the deletion is left to confirm (any side's
        // pick removes the path).
        let cards = if kind == Whole::DeletedByBoth {
            div().flex().gap(px(12.)).child(card(ConflictSide::Ours))
        } else {
            div()
                .flex()
                .gap(px(12.))
                .child(card(ConflictSide::Ours))
                .child(card(ConflictSide::Theirs))
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .justify_center()
            .overflow_hidden()
            .px(px(16.))
            .py(px(24.))
            .child(
                div()
                    .w_full()
                    .max_w(px(760.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .text_size(FS_LG)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(px(560.))
                            .text_color(colors.muted)
                            .child(self.kind_note(kind)),
                    )
                    .child(cards),
            )
    }

    fn render_failed(&self, message: &str, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let view = cx.entity();
        let take = |side: ConflictSide| {
            let view = view.clone();
            Button::new(format!("cfe-take-{side:?}"))
                .label(ui::t!(
                    "changes.conflict.take",
                    branch = self.side_label(side)
                ))
                .disabled(self.saving.is_busy())
                .on_click(move |_, _, cx| {
                    view.update(cx, |editor, cx| editor.take_whole(side, cx));
                })
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .child(
                div()
                    .max_w(px(560.))
                    .text_color(colors.error)
                    .child(ui::t!("changes.editor.load_failed", error = message)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(take(ConflictSide::Ours))
                    .child(take(ConflictSide::Theirs)),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let view = cx.entity();
        let mut bar = div()
            .min_h(px(48.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(colors.surface)
            .border_t_1()
            .border_color(colors.border)
            .text_size(FS_SM);

        if let Some(leave) = self.confirm.clone() {
            let (discard_view, keep_view) = (view.clone(), view);
            let (ask, discard) = match leave {
                Leave::TakeAll(_) => (
                    ui::t!("changes.editor.replace_ask"),
                    ui::t!("changes.editor.replace"),
                ),
                Leave::ReplaceDisk => (
                    ui::t!("changes.editor.replace_disk_ask"),
                    ui::t!("changes.editor.replace"),
                ),
                _ => (
                    ui::t!("changes.editor.discard_ask", path = self.path),
                    ui::t!("changes.editor.discard"),
                ),
            };
            return bar
                .child(Icon::new(IconName::Warn).color(colors.warning))
                .child(ask)
                .child(div().flex_1())
                .child(
                    Button::danger("cfe-discard")
                        .label(discard)
                        .on_click(move |_, _, cx| {
                            discard_view.update(cx, |editor, cx| editor.leave(leave.clone(), cx));
                        }),
                )
                .child(
                    Button::new("cfe-keep")
                        .label(ui::t!("changes.editor.keep_editing"))
                        .on_click(move |_, _, cx| {
                            keep_view.update(cx, |editor, cx| {
                                editor.confirm = None;
                                cx.notify();
                            });
                        }),
                );
        }

        // Status on the left.
        let status = match &self.load {
            Load::Text(state) => {
                let left = unresolved_count(&state.resolutions);
                Some(if left == 0 {
                    (
                        IconName::Check,
                        colors.success,
                        ui::t!("changes.editor.all_resolved"),
                    )
                } else {
                    (
                        IconName::Warn,
                        colors.warning,
                        ui::i18n::t_count("changes.editor.footer_left", left as u64, &[]),
                    )
                })
            }
            Load::Whole { choice, .. } => Some(if choice.is_some() {
                (
                    IconName::Check,
                    colors.success,
                    ui::t!("changes.editor.all_resolved"),
                )
            } else {
                (
                    IconName::Warn,
                    colors.warning,
                    ui::t!("changes.editor.choose"),
                )
            }),
            _ => None,
        };
        if let Some((icon, color, text)) = status {
            bar = bar.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_color(color)
                    .child(Icon::new(icon).color(color))
                    .child(text),
            );
        }
        bar = bar.child(div().flex_1());

        if matches!(self.load, Load::Text(_)) {
            let more_view = view.clone();
            let slot = self.more_bounds.clone();
            let bounds = self.more_bounds.clone();
            bar = bar.child(
                div().relative().child(bounds_probe(slot)).child(
                    Button::ghost("cfe-more")
                        .icon_only(IconName::ChevD)
                        .tooltip(ui::t!("changes.editor.more"))
                        .on_click(move |_, window, cx| {
                            let entries = [ConflictSide::Ours, ConflictSide::Theirs]
                                .into_iter()
                                .map(|side| {
                                    let view = more_view.clone();
                                    let label = more_view.read(cx).side_label(side).to_owned();
                                    MenuEntry::Item(
                                        MenuItem::new(ui::t!(
                                            "changes.editor.take_all",
                                            branch = label
                                        ))
                                        .icon(IconName::Check)
                                        .action(
                                            move |_, cx| {
                                                view.update(cx, |editor, cx| {
                                                    editor.request_take_all(side, cx)
                                                });
                                            },
                                        ),
                                    )
                                })
                                .collect::<Vec<_>>();
                            match *bounds.borrow() {
                                Some(anchor) => {
                                    menu::open_dropdown(anchor, entries, window, cx);
                                }
                                None => {
                                    menu::open_context_menu(
                                        window.mouse_position(),
                                        entries,
                                        window,
                                        cx,
                                    );
                                }
                            }
                        }),
                ),
            );
        }

        let (cancel_view, save_view) = (view.clone(), view);
        let can_save = self.can_save();
        let saveable = matches!(self.load, Load::Text(_) | Load::Whole { .. });
        bar = bar.child(
            Button::ghost("cfe-cancel")
                .label(ui::t!("changes.editor.cancel"))
                .on_click(move |_, _, cx| {
                    cancel_view.update(cx, |editor, cx| editor.cancel(cx));
                }),
        );
        if saveable {
            let mut save = Button::primary("cfe-save")
                .label(ui::t!("changes.editor.save"))
                .disabled(!can_save)
                .on_click(move |_, _, cx| {
                    save_view.update(cx, |editor, cx| editor.save(cx));
                });
            if !can_save && !self.saving.is_busy() {
                save = save.tooltip(ui::t!("changes.editor.save_blocked"));
            }
            bar = bar.child(save);
        }
        bar
    }
}

impl Render for ConflictEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.needs_focus {
            self.needs_focus = false;
            window.focus(&self.focus, cx);
        }
        let colors = cx.theme().colors;
        let body = match &self.load {
            Load::Loading => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(12.))
                .child(Skeleton::new("cfe-skeleton-1", px(320.)))
                .child(Skeleton::new("cfe-skeleton-2", px(260.)))
                .child(Skeleton::new("cfe-skeleton-3", px(290.))),
            Load::Failed(message) => self.render_failed(&message.clone(), cx),
            Load::Text(state) => self.render_text(state, cx),
            Load::Whole { kind, choice } => self.render_whole(*kind, *choice, cx),
        };
        div()
            .id("conflict-editor")
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.bg)
            .key_context("conflict-editor")
            .track_focus(&self.focus)
            .on_action(cx.listener(|editor, _: &PrevConflict, _, cx| editor.step_conflict(-1, cx)))
            .on_action(cx.listener(|editor, _: &NextConflict, _, cx| editor.step_conflict(1, cx)))
            .on_action(cx.listener(|editor, _: &PickOurs, _, cx| {
                editor.toggle_focused(ConflictSide::Ours, cx)
            }))
            .on_action(cx.listener(|editor, _: &PickTheirs, _, cx| {
                editor.toggle_focused(ConflictSide::Theirs, cx)
            }))
            .on_action(cx.listener(|editor, _: &SaveResolution, _, cx| editor.save(cx)))
            .on_action(
                cx.listener(|editor, _: &EditResult, window, cx| editor.edit_focused(window, cx)),
            )
            .on_action(cx.listener(|editor, _: &Cancel, _, cx| editor.cancel(cx)))
            .child(self.render_header(cx))
            .children(self.render_disk_banner(cx))
            .child(body)
            .child(self.render_footer(cx))
    }
}
