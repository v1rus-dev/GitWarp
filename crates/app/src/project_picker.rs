//! The Switch Project picker (Ctrl Alt P): a popup over any window content
//! that lists the saved projects, filters them as you type and opens the
//! picked one in this window, like opening it from the Welcome list.
//!
//! What a query shows is pure ([`Entry`], [`visible`], [`body`],
//! [`right_cells`]) so it is unit tested without a window; [`ProjectPicker`]
//! is the popup over it. The order is the Welcome list's
//! ([`crate::welcome_projects::ordered_projects`]) and the aggregate glyphs
//! come from [`crate::welcome_projects::aggregate_parts`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    actions, div, point, px, App, AppContext, Context, Decorations, Entity, FocusHandle,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
};

use git_core::Git;
use ui::actions::{Confirm, SelectNext, SelectPrev};
use ui::metrics::{FONT_UI, FS_BASE, FS_SM, R_MD, R_SM};
use ui::overlay::{self, LayerId};
use ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, Scrollbar, SearchField, TextInput,
    TextInputEvent,
};

use crate::format::home_dir;
use crate::project_status::{Aggregate, ProjectStatus};
use crate::projects::{project_where, ProjectRecord, ProjectWhere};
use crate::welcome_projects::{
    aggregate_parts, ordered_projects, project_aggregate, AggregatePart,
};
use crate::workspace::{SwitchProject, Workspace};
use crate::worktree_switcher::wrap;

actions!(project_picker, [Ignore]);

const CONTEXT: &str = "ProjectPicker";

/// The popup's width and where its top edge sits, as a share of the window.
const WIDTH: f32 = 520.;
const TOP_SHARE: f32 = 0.15;
/// Rows whose statuses are read at once: the first ones of the list.
const STATUS_ROWS: usize = 12;

/// Binds the picker's own keys in its key context. Called once at startup;
/// the key that opens it is bound with the other window shortcuts.
pub(crate) fn bind_keys(cx: &mut App) {
    // Tab must not walk the focus out of the popup.
    cx.bind_keys([
        gpui::KeyBinding::new("tab", Ignore, Some(CONTEXT)),
        gpui::KeyBinding::new("shift-tab", Ignore, Some(CONTEXT)),
    ]);
}

// ----- what a query shows (pure) -----

/// One saved project as the list needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub id: String,
    pub name: String,
    /// Where it lives: the folder, or "N locations".
    pub place: String,
    pub repos: usize,
}

impl Entry {
    fn new(project: &ProjectRecord, home: Option<&std::path::Path>) -> Self {
        let place = match project_where(project, home) {
            ProjectWhere::Folder(folder) => folder,
            ProjectWhere::Locations(n) => {
                ui::i18n::t_count("projects.welcome.locations", n as u64, &[]).to_string()
            }
        };
        Self {
            id: project.id.clone(),
            name: project.name.clone(),
            place,
            repos: project.repos.len(),
        }
    }
}

/// The indices of the entries `query` keeps, in list order: a case-insensitive
/// substring of the name and the location.
pub(crate) fn visible(entries: &[Entry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            query.is_empty()
                || format!("{} {}", entry.name, entry.place)
                    .to_lowercase()
                    .contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

/// What the popup's body shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Body {
    /// No saved project at all: the "No projects yet" block, without a list.
    Empty,
    /// Projects exist, the query keeps none.
    NoMatch,
    /// The list.
    Rows,
}

pub(crate) fn body(total: usize, shown: usize) -> Body {
    if total == 0 {
        Body::Empty
    } else if shown == 0 {
        Body::NoMatch
    } else {
        Body::Rows
    }
}

/// One glyph group at the right end of a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Cell {
    /// "N folder(s) missing" with the warning icon.
    Missing(SharedString),
    /// The number of repositories with changes, with the edit icon.
    Changes(usize),
    /// `↑N↓M`: commits to push and to pull.
    Ahead { push: usize, pull: usize },
}

/// The right-hand cells of a row. Missing folders replace the rest (the
/// counts of a project that cannot be read completely are not the news);
/// nothing is shown until every repository was read, or when all is clean.
pub(crate) fn right_cells(aggregate: Option<&Aggregate>) -> Vec<Cell> {
    let Some(aggregate) = aggregate else {
        return Vec::new();
    };
    if let Some((_, text, _)) = aggregate_parts(aggregate)
        .into_iter()
        .find(|(part, _, _)| *part == AggregatePart::Missing)
    {
        return vec![Cell::Missing(text)];
    }
    let mut cells = Vec::new();
    if aggregate.with_changes > 0 {
        cells.push(Cell::Changes(aggregate.with_changes));
    }
    if aggregate.to_push > 0 || aggregate.to_pull > 0 {
        cells.push(Cell::Ahead {
            push: aggregate.to_push,
            pull: aggregate.to_pull,
        });
    }
    cells
}

/// The `↑N↓M` text, leaving out the side that is zero.
fn ahead_text(push: usize, pull: usize) -> String {
    let mut text = String::new();
    if push > 0 {
        text.push_str(&format!("↑{push}"));
    }
    if pull > 0 {
        text.push_str(&format!("↓{pull}"));
    }
    text
}

// ----- the popup -----

/// Opens the picker over the window and focuses its filter. `current` is the
/// project this window shows, if any. Closing it (Esc, a click outside, a
/// pick) returns the focus to where it was.
pub(crate) fn open(
    workspace: WeakEntity<Workspace>,
    current: Option<String>,
    git: Option<Arc<Git>>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ProjectPicker> {
    let input = cx.new(|cx| {
        let mut input = TextInput::new(window, cx);
        input.set_placeholder(ui::t!("projects.picker.placeholder"), cx);
        input
    });
    let view = cx.new(|cx| ProjectPicker::new(workspace, current, git, input.clone(), window, cx));
    let area = overlay_area(window);
    let position = point(
        area.0 + (area.2 - px(WIDTH)).max(px(0.)) / 2.,
        area.1 + area.3 * TOP_SHARE,
    );
    let layer = overlay::open_popover(position, view.clone().into(), window, cx);
    let focus = view.update(cx, |view, _| {
        view.layer = Some(layer);
        view.focus.clone()
    });
    // With projects the filter takes the keys; without, the popup itself.
    if view.read(cx).total() > 0 {
        let focus = input.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
    } else {
        window.focus(&focus, cx);
    }
    view
}

/// The area the overlay layer covers: (left, top, width, height) of the
/// window less the client-side frame's shadow band.
fn overlay_area(window: &Window) -> (gpui::Pixels, gpui::Pixels, gpui::Pixels, gpui::Pixels) {
    let viewport = window.viewport_size();
    match (window.window_decorations(), window.client_inset()) {
        (Decorations::Client { .. }, Some(inset)) => (
            inset,
            inset,
            (viewport.width - inset * 2.).max(px(0.)),
            (viewport.height - inset * 2.).max(px(0.)),
        ),
        _ => (px(0.), px(0.), viewport.width, viewport.height),
    }
}

pub(crate) struct ProjectPicker {
    layer: Option<LayerId>,
    workspace: WeakEntity<Workspace>,
    input: Entity<TextInput>,
    /// The popup's own focus, for the state without a filter.
    focus: FocusHandle,
    /// The saved projects, most recently opened first.
    projects: Vec<ProjectRecord>,
    entries: Vec<Entry>,
    current: Option<String>,
    /// The statuses behind the aggregate glyphs.
    status: Entity<ProjectStatus>,
    /// Repositories already asked for.
    requested: HashSet<PathBuf>,
    query: String,
    /// Indices into `entries` the query keeps.
    shown: Vec<usize>,
    /// Index into `shown`.
    selected: usize,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl ProjectPicker {
    fn new(
        workspace: WeakEntity<Workspace>,
        current: Option<String>,
        git: Option<Arc<Git>>,
        input: Entity<TextInput>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let projects = ordered_projects(cx);
        let home = home_dir();
        let entries: Vec<Entry> = projects
            .iter()
            .map(|project| Entry::new(project, home.as_deref()))
            .collect();
        let status = cx.new(|_| ProjectStatus::new(git));
        let subscriptions = vec![
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &TextInputEvent, window, cx| match event {
                    TextInputEvent::Changed(text) => this.set_query(text.clone(), cx),
                    TextInputEvent::Submit => this.activate(this.selected, window, cx),
                },
            ),
            cx.observe(&status, |_, _, cx| cx.notify()),
        ];
        let mut this = Self {
            layer: None,
            workspace,
            input,
            focus: cx.focus_handle(),
            projects,
            entries,
            current,
            status,
            requested: HashSet::new(),
            query: String::new(),
            shown: Vec::new(),
            selected: 0,
            scroll: ScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }

    /// How many projects are saved.
    pub(crate) fn total(&self) -> usize {
        self.entries.len()
    }

    /// Whether the popup's layer was closed (Esc, a click outside, a pick).
    pub(crate) fn layer_gone(&self, window: &Window, cx: &App) -> bool {
        match self.layer {
            Some(layer) => overlay::layer_view(layer, window, cx).is_none(),
            None => true,
        }
    }

    /// The ids of the listed projects, in the order shown (for tests).
    #[cfg(test)]
    pub(crate) fn shown_ids_for_test(&self) -> Vec<String> {
        self.shown
            .iter()
            .map(|&index| self.entries[index].id.clone())
            .collect()
    }

    /// The highlighted project's id (for tests).
    #[cfg(test)]
    pub(crate) fn highlighted_for_test(&self) -> Option<String> {
        self.shown
            .get(self.selected)
            .map(|&index| self.entries[index].id.clone())
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(layer) = self.layer.take() {
            overlay::close(layer, window, cx);
        }
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self.selected = 0;
        self.refresh(cx);
        self.scroll.scroll_to_item(0);
    }

    /// Recomputes the rows for the current query and asks for the statuses of
    /// the first ones.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.shown = visible(&self.entries, &self.query);
        self.selected = self.selected.min(self.shown.len().saturating_sub(1));
        let paths: Vec<PathBuf> = self
            .shown
            .iter()
            .take(STATUS_ROWS)
            .flat_map(|&index| {
                self.projects[index]
                    .repos
                    .iter()
                    .map(|repo| repo.path.clone())
            })
            .filter(|path| self.requested.insert(path.clone()))
            .collect();
        if !paths.is_empty() {
            self.status
                .update(cx, |status, cx| status.refresh(paths, cx));
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.selected = wrap(self.selected, delta, self.shown.len());
        self.scroll.scroll_to_item(self.selected);
        cx.notify();
    }

    /// Opens row `index` of the list in this window and closes the popup; on
    /// the project this window shows, it only closes.
    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&entry) = self.shown.get(index) else {
            return;
        };
        // Already closed (the key and the click can both arrive).
        if self.layer.is_none() {
            return;
        }
        let id = self.entries[entry].id.clone();
        self.close(window, cx);
        if self.current.as_deref() == Some(id.as_str()) {
            return;
        }
        self.workspace
            .update(cx, |workspace, cx| workspace.open_project(&id, window, cx))
            .ok();
    }

    /// "New Project…": closes the popup and opens the dialog.
    fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        self.workspace
            .update(cx, |workspace, cx| workspace.new_project_dialog(window, cx))
            .ok();
    }

    fn render_cell(cell: &Cell, selected: bool, colors: ui::ThemeColors) -> impl IntoElement {
        let (tone, warn) = if selected {
            (colors.selection_sub, colors.selection_sub)
        } else {
            (colors.muted, colors.warning)
        };
        let chip = div().flex().items_center().gap(px(4.)).whitespace_nowrap();
        match cell {
            Cell::Missing(text) => chip
                .text_color(warn)
                .child(Icon::new(IconName::Warn).size(px(12.)).color(warn))
                .child(text.clone()),
            Cell::Changes(count) => chip
                .text_color(warn)
                .child(Icon::new(IconName::Edit).size(px(12.)).color(warn))
                .child(count.to_string()),
            Cell::Ahead { push, pull } => chip.text_color(tone).child(ahead_text(*push, *pull)),
        }
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let entry = &self.entries[self.shown[index]];
        let selected = index == self.selected;
        let is_current = self.current.as_deref() == Some(entry.id.as_str());
        let aggregate = project_aggregate(&self.projects[self.shown[index]], self.status.read(cx));
        let cells = right_cells(aggregate.as_ref());
        let (text, sub, icon, check) = if selected {
            (
                colors.selection_fg,
                colors.selection_sub,
                colors.selection_sub,
                colors.selection_sub,
            )
        } else {
            (colors.text, colors.muted, colors.muted, colors.accent)
        };
        let subtitle = format!(
            "{} · {}",
            ui::i18n::t_count("projects.welcome.repos", entry.repos as u64, &[]),
            entry.place
        );
        div()
            .id(("project-picker-row", index))
            .debug_selector(move || format!("project-picker-row-{index}"))
            .h(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .rounded(R_SM)
            .cursor_pointer()
            .text_color(text)
            .when(selected, |row| row.bg(colors.selection))
            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                if this.selected != index {
                    this.selected = index;
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.activate(index, window, cx);
            }))
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .when(is_current, |slot| {
                        slot.child(Icon::new(IconName::Check).size(px(14.)).color(check))
                    }),
            )
            .child(
                div()
                    .w(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(Icon::new(IconName::Box).size(px(14.)).color(icon)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::BOLD)
                            .text_color(text)
                            .child(entry.name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(FS_SM)
                            .text_color(sub)
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(FS_SM)
                    .text_color(sub)
                    .when(is_current, |side| {
                        side.child(div().child(ui::t!("projects.picker.current")))
                    })
                    .children(
                        cells
                            .iter()
                            .map(|cell| Self::render_cell(cell, selected, colors)),
                    ),
            )
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div()
            .debug_selector(|| "project-picker-empty".to_owned())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .px(px(20.))
            .py(px(32.))
            .text_center()
            .child(Icon::new(IconName::Box).size(px(22.)).color(colors.muted))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(ui::t!("projects.picker.empty_title")),
            )
            .child(
                div()
                    .text_color(colors.muted)
                    .child(ui::t!("projects.picker.empty_body")),
            )
            .child(
                Button::primary("project-picker-empty-new")
                    .icon(IconName::Plus)
                    .label(ui::t!("projects.picker.new"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_project(window, cx))),
            )
    }
}

impl Render for ProjectPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let state = body(self.entries.len(), self.shown.len());

        let content = match state {
            Body::Empty => self.render_empty(cx).into_any_element(),
            Body::NoMatch | Body::Rows => {
                let top = div()
                    .flex_none()
                    .p(px(10.))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(SearchField::new(
                        "project-picker-filter",
                        self.input.clone(),
                    ));
                let list = if state == Body::NoMatch {
                    div()
                        .debug_selector(|| "project-picker-none".to_owned())
                        .flex()
                        .justify_center()
                        .px(px(12.))
                        .py(px(22.))
                        .text_color(colors.muted)
                        .child(ui::t!("projects.picker.none"))
                        .into_any_element()
                } else {
                    let mut rows = div()
                        .id("project-picker-list")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .p(px(6.))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll);
                    for index in 0..self.shown.len() {
                        rows = rows.child(self.render_row(index, cx));
                    }
                    div()
                        .flex()
                        .flex_row()
                        .min_h_0()
                        .max_h(px(300.))
                        .child(rows)
                        .child(Scrollbar::vertical(
                            "project-picker-scrollbar",
                            self.scroll.clone(),
                        ))
                        .into_any_element()
                };
                let footer = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .px(px(10.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        Button::ghost("project-picker-new")
                            .size(ButtonSize::Small)
                            .icon(IconName::Plus)
                            .label(ui::t!("projects.picker.new"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_project(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .child(ui::t!("projects.picker.hint")),
                    );
                div()
                    .flex()
                    .flex_col()
                    .child(top)
                    .child(list)
                    .child(footer)
                    .into_any_element()
            }
        };

        div()
            .debug_selector(|| "project-picker".to_owned())
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .w(px(WIDTH))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border_strong)
            .rounded(R_MD)
            .shadow(cx.theme().pop_shadow())
            .font_family(FONT_UI)
            .text_size(FS_BASE)
            .text_color(colors.text)
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|_, _: &Ignore, _, _| {}))
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.activate(this.selected, window, cx);
            }))
            // Ctrl Alt P again closes it.
            .on_action(cx.listener(|this, _: &SwitchProject, window, cx| this.close(window, cx)))
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::test_support::{self, TempRepo};

    fn entry(name: &str, place: &str) -> Entry {
        Entry {
            id: format!("p-{name}"),
            name: name.to_owned(),
            place: place.to_owned(),
            repos: 2,
        }
    }

    fn entries() -> Vec<Entry> {
        vec![
            entry("Backend", "~/work/backend"),
            entry("Docs", "~/Notes/docs"),
            entry("Mobile", "3 locations"),
        ]
    }

    #[test]
    fn an_empty_query_lists_every_project_in_order() {
        assert_eq!(visible(&entries(), ""), [0, 1, 2]);
        assert_eq!(visible(&entries(), "   "), [0, 1, 2]);
    }

    #[test]
    fn the_filter_is_a_case_insensitive_substring_of_name_and_location() {
        let all = entries();
        assert_eq!(visible(&all, "BACK"), [0]);
        assert_eq!(visible(&all, "notes"), [1]);
        assert_eq!(visible(&all, "locations"), [2]);
        // A substring, not a fuzzy match.
        assert!(visible(&all, "bcd").is_empty());
        // The name and the location are one text.
        assert_eq!(visible(&all, "backend ~/work"), [0]);
    }

    #[test]
    fn the_body_tells_no_projects_from_no_match() {
        assert_eq!(body(0, 0), Body::Empty);
        assert_eq!(body(3, 0), Body::NoMatch);
        assert_eq!(body(3, 2), Body::Rows);
    }

    #[test]
    fn the_highlight_wraps_at_both_ends() {
        assert_eq!(wrap(2, 1, 3), 0);
        assert_eq!(wrap(0, -1, 3), 2);
        assert_eq!(wrap(0, 1, 0), 0);
    }

    fn aggregate(
        with_changes: usize,
        to_pull: usize,
        to_push: usize,
        unreadable: usize,
    ) -> Aggregate {
        Aggregate {
            with_changes,
            to_pull,
            to_push,
            unreadable,
        }
    }

    #[test]
    fn the_right_cells_show_changes_and_what_to_push_and_pull() {
        assert!(right_cells(None).is_empty());
        assert!(right_cells(Some(&aggregate(0, 0, 0, 0))).is_empty());
        assert_eq!(
            right_cells(Some(&aggregate(3, 4, 2, 0))),
            [Cell::Changes(3), Cell::Ahead { push: 2, pull: 4 }]
        );
        assert_eq!(
            right_cells(Some(&aggregate(0, 0, 1, 0))),
            [Cell::Ahead { push: 1, pull: 0 }]
        );
    }

    #[test]
    fn missing_folders_replace_the_other_cells() {
        let cells = right_cells(Some(&aggregate(3, 4, 2, 2)));
        assert_eq!(cells.len(), 1);
        match &cells[0] {
            Cell::Missing(text) => assert_eq!(text.as_ref(), "2 folders missing"),
            other => panic!("expected the missing cell, got {other:?}"),
        }
    }

    #[test]
    fn ahead_text_leaves_out_a_zero_side() {
        assert_eq!(ahead_text(2, 4), "↑2↓4");
        assert_eq!(ahead_text(0, 4), "↓4");
        assert_eq!(ahead_text(2, 0), "↑2");
    }

    fn repo(name: &str) -> TempRepo {
        let repo = TempRepo::new(name);
        repo.commit("a.txt", "one");
        repo
    }

    fn open_picker(cx: &mut VisualTestContext) -> Entity<ProjectPicker> {
        cx.update(|window, cx| window.dispatch_action(Box::new(SwitchProject), cx));
        cx.run_until_parked();
        let workspace = cx
            .update(|window, _| window.root::<Workspace>().flatten())
            .expect("the root view is the workspace");
        let picker = cx
            .update(|_, cx| workspace.read(cx).project_picker_for_test())
            .expect("the picker is open");
        assert!(cx.debug_bounds("project-picker").is_some());
        picker
    }

    fn shown_id(cx: &mut VisualTestContext, workspace: &Entity<Workspace>) -> Option<String> {
        cx.update(|_, cx| {
            workspace
                .read(cx)
                .project_for_test()
                .map(|session| session.read(cx).project_id().to_owned())
        })
    }

    #[gpui::test]
    fn the_projects_come_last_opened_first_and_the_panel_is_520_wide(cx: &mut TestAppContext) {
        let (a, b) = (repo("pk-order-a"), repo("pk-order-b"));
        let ids = test_support::seed_projects(
            cx,
            &[
                ("alpha", vec![a.path().to_path_buf()]),
                ("beta", vec![b.path().to_path_buf()]),
            ],
        );
        let (mut cx, _workspace) = test_support::open_workspace(test_support::git(), cx);
        let picker = open_picker(&mut cx);
        // On Welcome the picker is available too; beta was opened last.
        assert_eq!(
            picker.read_with(&cx, |picker, _| picker.shown_ids_for_test()),
            [ids[1].clone(), ids[0].clone()]
        );
        let panel = cx.debug_bounds("project-picker").unwrap();
        assert_eq!(panel.size.width, px(520.));
        assert!(cx.debug_bounds("project-picker-row-1").is_some());
    }

    #[gpui::test]
    fn enter_opens_the_highlighted_project_in_this_window(cx: &mut TestAppContext) {
        let (a, b) = (repo("pk-open-a"), repo("pk-open-b"));
        let ids = test_support::seed_projects(
            cx,
            &[
                ("alpha", vec![a.path().to_path_buf()]),
                ("beta", vec![b.path().to_path_buf()]),
            ],
        );
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        test_support::open_project(&workspace, &ids[0], &mut cx);
        assert_eq!(shown_id(&mut cx, &workspace), Some(ids[0].clone()));

        // Opening alpha made it the most recent: it is first, and current.
        let picker = open_picker(&mut cx);
        assert_eq!(
            picker.read_with(&cx, |picker, _| picker.highlighted_for_test()),
            Some(ids[0].clone())
        );
        cx.simulate_keystrokes("down");
        assert_eq!(
            picker.read_with(&cx, |picker, _| picker.highlighted_for_test()),
            Some(ids[1].clone())
        );
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.run_until_parked();

        assert!(cx.debug_bounds("project-picker").is_none(), "it closed");
        assert_eq!(shown_id(&mut cx, &workspace), Some(ids[1].clone()));
    }

    #[gpui::test]
    fn enter_on_the_current_project_only_closes_the_picker(cx: &mut TestAppContext) {
        let a = repo("pk-cur-a");
        let ids = test_support::seed_projects(cx, &[("alpha", vec![a.path().to_path_buf()])]);
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        let session = test_support::open_project(&workspace, &ids[0], &mut cx);

        open_picker(&mut cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();

        assert!(cx.debug_bounds("project-picker").is_none());
        let same = cx.update(|_, cx| workspace.read(cx).project_for_test() == Some(session));
        assert!(same, "the session was not replaced");
    }

    #[gpui::test]
    fn down_wraps_to_the_first_row_and_up_to_the_last(cx: &mut TestAppContext) {
        let (a, b) = (repo("pk-wrap-a"), repo("pk-wrap-b"));
        let ids = test_support::seed_projects(
            cx,
            &[
                ("alpha", vec![a.path().to_path_buf()]),
                ("beta", vec![b.path().to_path_buf()]),
            ],
        );
        let (mut cx, _workspace) = test_support::open_workspace(test_support::git(), cx);
        let picker = open_picker(&mut cx);
        let highlighted =
            |cx: &VisualTestContext| picker.read_with(cx, |p, _| p.highlighted_for_test());
        assert_eq!(highlighted(&cx), Some(ids[1].clone()));
        cx.simulate_keystrokes("up");
        assert_eq!(highlighted(&cx), Some(ids[0].clone()));
        cx.simulate_keystrokes("down");
        assert_eq!(highlighted(&cx), Some(ids[1].clone()));
    }

    #[gpui::test]
    fn typing_filters_and_a_miss_says_no_projects_match(cx: &mut TestAppContext) {
        let (a, b) = (repo("pk-filter-a"), repo("pk-filter-b"));
        let ids = test_support::seed_projects(
            cx,
            &[
                ("alpha", vec![a.path().to_path_buf()]),
                ("beta", vec![b.path().to_path_buf()]),
            ],
        );
        let (mut cx, _workspace) = test_support::open_workspace(test_support::git(), cx);
        let picker = open_picker(&mut cx);
        cx.simulate_input("ALP");
        cx.run_until_parked();
        assert_eq!(
            picker.read_with(&cx, |picker, _| picker.shown_ids_for_test()),
            [ids[0].clone()]
        );
        cx.simulate_input("zzz");
        cx.run_until_parked();
        assert!(cx.debug_bounds("project-picker-none").is_some());
        assert!(cx.debug_bounds("project-picker-row-0").is_none());
    }

    #[gpui::test]
    fn escape_closes_the_picker(cx: &mut TestAppContext) {
        let a = repo("pk-esc-a");
        test_support::seed_projects(cx, &[("alpha", vec![a.path().to_path_buf()])]);
        let (mut cx, _workspace) = test_support::open_workspace(test_support::git(), cx);
        open_picker(&mut cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("project-picker").is_none());
    }

    #[gpui::test]
    fn without_projects_the_picker_offers_to_make_one(cx: &mut TestAppContext) {
        test_support::seed_no_projects(cx);
        let (mut cx, _workspace) = test_support::open_workspace(test_support::git(), cx);
        let picker = open_picker(&mut cx);
        assert_eq!(picker.read_with(&cx, |picker, _| picker.total()), 0);
        assert!(cx.debug_bounds("project-picker-empty").is_some());
        assert!(cx.debug_bounds("project-picker-filter").is_none());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("project-picker").is_none());
    }

    #[gpui::test]
    fn the_picker_opens_over_a_single_repository_and_new_project_closes_it(
        cx: &mut TestAppContext,
    ) {
        let a = repo("pk-repo-a");
        test_support::seed_projects(cx, &[("alpha", vec![a.path().to_path_buf()])]);
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        let path = a.path().to_path_buf();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_repository(path, window, cx)
            });
        });
        cx.run_until_parked();
        let picker = open_picker(&mut cx);

        picker.update_in(&mut cx, |picker, window, cx| picker.new_project(window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("project-picker").is_none());
        // Closing the picker handed the keys back to the repository.
        assert!(cx.update(|_, cx| workspace.read(cx).repository_for_test().is_some()));
    }

    #[gpui::test]
    fn a_second_open_request_leaves_the_open_picker_alone(cx: &mut TestAppContext) {
        let a = repo("pk-twice-a");
        test_support::seed_projects(cx, &[("alpha", vec![a.path().to_path_buf()])]);
        let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
        let first = open_picker(&mut cx);
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_project_picker(window, cx)
            });
        });
        cx.run_until_parked();
        let second = cx
            .update(|_, cx| workspace.read(cx).project_picker_for_test())
            .unwrap();
        assert_eq!(first, second);
    }
}
