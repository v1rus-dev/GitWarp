//! The Projects section of the welcome screen: the list above Recent, its row
//! menu (Open, Rename…, Remove…) and the Rename dialog.
//!
//! [`ProjectsState`] is a field of the welcome view; it re-reads the projects
//! from the settings global and owns the dialogs opened from the section.

use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    canvas, div, px, transparent_black, App, AppContext, Bounds, ClickEvent, Context, ElementId,
    Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Point, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Subscription, WeakEntity, Window,
};

use git_core::Git;

use ui::metrics::{FONT_MONO, FS_BASE, FS_LG, FS_SM, MONO, R_MD};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{
    dialog, menu, overlay, toast, Button, ButtonSize, Dialog, DialogFocus, DialogHost, Icon,
    IconName, MenuEntry, MenuItem, TextInput, TextInputEvent, ToastKind, Tooltip,
};

use crate::format::relative_time;
use crate::history_view::unix_now;
use crate::new_project_dialog::{field_shell, name_error_text, NewProjectDialog};
use crate::project_status::{aggregate, Aggregate, ProjectStatus};
use crate::projects::{
    project_where, remove_project, rename_project, validate_project_name, ProjectRecord,
    ProjectWhere,
};
use crate::welcome::WelcomeView;
use crate::workspace::Workspace;

/// One project row: the same height as a recent row.
const ROW_H: f32 = 44.;
/// The columns after the name, from the design: repositories, aggregate, when.
const COUNT_W: f32 = 92.;
const AGGREGATE_W: f32 = 190.;
const WHEN_W: f32 = 74.;
/// The list scrolls past this many rows, so a long list cannot push Recent out.
const ROWS_SHOWN: f32 = 3.;

/// Runs `f` on the projects held by the settings global (none without one).
pub(crate) fn with_projects<R>(cx: &App, f: impl FnOnce(&[ProjectRecord]) -> R) -> R {
    match cx.try_global::<crate::AppSettings>() {
        Some(state) => f(&state.settings.projects),
        None => f(&[]),
    }
}

/// The saved projects, most recently opened first. Stable: projects never
/// opened keep their creation order. The Welcome list and the Switch Project
/// picker share this order.
pub(crate) fn ordered_projects(cx: &App) -> Vec<ProjectRecord> {
    let mut projects = with_projects(cx, <[ProjectRecord]>::to_vec);
    projects.sort_by_key(|project| std::cmp::Reverse(project.last_opened));
    projects
}

/// The section's state, kept by the welcome view.
pub(crate) struct ProjectsState {
    /// The projects as listed: most recently opened first.
    projects: Vec<ProjectRecord>,
    workspace: WeakEntity<Workspace>,
    home: Option<PathBuf>,
    /// One focus handle per row, so Enter opens the focused project.
    focus: Vec<FocusHandle>,
    new_dialog: Option<Entity<NewProjectDialog>>,
    rename_dialog: Option<Entity<RenameDialog>>,
    /// The focus of the left column's New project… row.
    new_focus: FocusHandle,
    /// The statuses behind the aggregate column, read for the rows on show
    /// only and kept for as long as this Welcome screen lives.
    status: Entity<ProjectStatus>,
    /// Repositories already asked for.
    requested: HashSet<PathBuf>,
    /// The list's scroll, to tell which rows are on show.
    scroll: ScrollHandle,
    _status: Subscription,
}

impl ProjectsState {
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        home: Option<PathBuf>,
        git: Option<Arc<Git>>,
        cx: &mut Context<WelcomeView>,
    ) -> Self {
        let status = cx.new(|_| ProjectStatus::new(git));
        let observer = cx.observe(&status, |_, _, cx| cx.notify());
        let mut state = Self {
            projects: Vec::new(),
            workspace,
            home,
            focus: Vec::new(),
            new_dialog: None,
            rename_dialog: None,
            new_focus: cx.focus_handle().tab_stop(true),
            status,
            requested: HashSet::new(),
            scroll: ScrollHandle::new(),
            _status: observer,
        };
        state.sync(cx);
        state
    }

    /// The git handle changed: everything is read again once it shows.
    pub(crate) fn set_git(&mut self, git: Option<Arc<Git>>, cx: &mut Context<WelcomeView>) {
        self.status.update(cx, |status, _| status.set_git(git));
        self.requested.clear();
    }

    /// Asks for the statuses of the repositories of the project rows on show
    /// (the first rows, then the ones the list is scrolled to), those not
    /// asked for yet. At most four reads run at a time.
    pub(crate) fn request_visible(&mut self, cx: &mut Context<WelcomeView>) {
        let first = (-f32::from(self.scroll.offset().y) / ROW_H).floor().max(0.) as usize;
        let paths: Vec<PathBuf> = self
            .projects
            .iter()
            .skip(first)
            .take(ROWS_SHOWN as usize + 1)
            .flat_map(|project| project.repos.iter().map(|repo| repo.path.clone()))
            .filter(|path| self.requested.insert(path.clone()))
            .collect();
        if !paths.is_empty() {
            self.status
                .update(cx, |status, cx| status.refresh(paths, cx));
        }
    }

    /// Window activation: what was asked for is read again, at most every 30 s.
    pub(crate) fn refresh_on_activation(&mut self, cx: &mut Context<WelcomeView>) {
        let paths: Vec<PathBuf> = self.requested.iter().cloned().collect();
        let now = Instant::now();
        self.status
            .update(cx, |status, cx| status.refresh_throttled(paths, now, cx));
    }

    /// The aggregate of the project with `id`, once every repository of it was read.
    #[cfg(test)]
    pub(crate) fn aggregate_of(&self, id: &str, cx: &App) -> Option<Aggregate> {
        let project = self.projects.iter().find(|project| project.id == id)?;
        project_aggregate(project, self.status.read(cx))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.projects.is_empty()
    }

    pub(crate) fn new_focus(&self) -> FocusHandle {
        self.new_focus.clone()
    }

    /// Re-reads the projects from the settings; returns whether the list changed.
    pub(crate) fn sync(&mut self, cx: &mut Context<WelcomeView>) -> bool {
        let projects = ordered_projects(cx);
        if projects == self.projects {
            return false;
        }
        self.projects = projects;
        self.focus.truncate(self.projects.len());
        while self.focus.len() < self.projects.len() {
            self.focus.push(cx.focus_handle().tab_stop(true));
        }
        true
    }

    fn open(&self, id: &str, window: &mut Window, cx: &mut Context<WelcomeView>) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.open_project(id, window, cx));
        }
    }

    /// Opens the New project dialog; an open one is left alone.
    pub(crate) fn open_new_dialog(&mut self, window: &mut Window, cx: &mut Context<WelcomeView>) {
        if let Some(dialog) = &self.new_dialog {
            if !dialog.read(cx).layer_gone(window, cx) {
                return;
            }
        }
        self.new_dialog = Some(crate::new_project_dialog::open(
            self.workspace.clone(),
            window,
            cx,
        ));
    }

    fn open_rename_dialog(&mut self, id: &str, window: &mut Window, cx: &mut Context<WelcomeView>) {
        let Some(project) = self.projects.iter().find(|project| project.id == id) else {
            return;
        };
        let view = cx.entity().downgrade();
        let after: Rc<dyn Fn(&mut App)> = Rc::new(move |cx| {
            view.update(cx, |view, cx| {
                view.projects.sync(cx);
                cx.notify();
            })
            .ok();
        });
        self.rename_dialog = Some(open_rename(
            project.id.clone(),
            project.name.clone(),
            after,
            window,
            cx,
        ));
    }

    /// Remove…: asks first; the repositories on disk are not touched.
    fn confirm_remove(&self, id: &str, window: &mut Window, cx: &mut Context<WelcomeView>) {
        let Some(project) = self.projects.iter().find(|project| project.id == id) else {
            return;
        };
        let view = cx.entity().downgrade();
        confirm_remove_project(
            project.id.clone(),
            project.name.clone(),
            move |_, cx| {
                view.update(cx, |view, cx| {
                    view.projects.sync(cx);
                    cx.notify();
                })
                .ok();
            },
            window,
            cx,
        );
    }

    /// The row menu at `position`: Open, Rename…, Remove….
    fn open_menu(
        &self,
        id: &str,
        position: Point<Pixels>,
        from_keyboard: bool,
        window: &mut Window,
        cx: &mut Context<WelcomeView>,
    ) {
        let weak = cx.entity().downgrade();
        let run =
            |command: fn(&mut ProjectsState, &str, &mut Window, &mut Context<WelcomeView>)| {
                let (weak, id) = (weak.clone(), id.to_owned());
                move |window: &mut Window, cx: &mut App| {
                    weak.update(cx, |view, cx| command(&mut view.projects, &id, window, cx))
                        .ok();
                }
            };
        let entries = vec![
            MenuEntry::Item(
                MenuItem::new(ui::t!("projects.menu.open"))
                    .icon(IconName::Box)
                    .shortcut("Enter")
                    .action(run(|state, id, window, cx| state.open(id, window, cx))),
            ),
            MenuEntry::Item(
                MenuItem::new(ui::t!("projects.menu.rename"))
                    .icon(IconName::Edit)
                    .action(run(|state, id, window, cx| {
                        state.open_rename_dialog(id, window, cx)
                    })),
            ),
            MenuEntry::Separator,
            MenuEntry::Item(
                MenuItem::new(ui::t!("projects.menu.remove"))
                    .icon(IconName::Trash)
                    .danger()
                    .action(run(|state, id, window, cx| {
                        state.confirm_remove(id, window, cx)
                    })),
            ),
        ];
        if from_keyboard {
            menu::open_context_menu_from_keyboard(position, entries, window, cx);
        } else {
            menu::open_context_menu(position, entries, window, cx);
        }
    }

    /// Forgets dialogs whose layer was closed with Esc or the scrim.
    pub(crate) fn prune(&mut self, window: &Window, cx: &App) {
        if self
            .new_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.read(cx).layer_gone(window, cx))
        {
            self.new_dialog = None;
        }
        if self
            .rename_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.read(cx).layer_gone(window, cx))
        {
            self.rename_dialog = None;
        }
    }
}

/// The Projects header, list (or the empty state) of the welcome screen.
pub(crate) fn render_projects(
    state: &ProjectsState,
    view: WeakEntity<WelcomeView>,
    cx: &App,
) -> impl IntoElement {
    let colors = cx.theme().colors;
    let now = unix_now();

    let new_view = view.clone();
    let header = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(FS_LG)
                .font_weight(FontWeight::BOLD)
                .child(ui::t!("projects.welcome.title")),
        )
        .child(
            Button::new("projects-new")
                .size(ButtonSize::Small)
                .icon(IconName::Plus)
                .label(ui::t!("projects.welcome.new"))
                .tooltip(ui::t!("projects.welcome.new_tip"))
                .on_click(move |_, window, cx| {
                    new_view
                        .update(cx, |view, cx| view.projects.open_new_dialog(window, cx))
                        .ok();
                }),
        );

    let panel = div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .bg(colors.bg)
        .border_1()
        .border_color(colors.border)
        .rounded(R_MD)
        .overflow_hidden();
    let panel = {
        let count = state.projects.len();
        let scroll_view = view.clone();
        let mut rows = div()
            .id("projects-list")
            .debug_selector(|| "projects-list".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .max_h(px(ROW_H * ROWS_SHOWN))
            .overflow_y_scroll()
            .track_scroll(&state.scroll)
            // Rows scrolled into view get their statuses read (after the
            // wheel was applied).
            .on_scroll(move |_, window, cx| {
                let view = scroll_view.clone();
                window.defer(cx, move |_, cx| {
                    view.update(cx, |view, cx| {
                        view.projects.request_visible(cx);
                        cx.notify();
                    })
                    .ok();
                });
            });
        let status = state.status.read(cx);
        for (index, project) in state.projects.iter().enumerate() {
            rows = rows.child(project_row(
                index,
                project,
                project_aggregate(project, status),
                index + 1 == count,
                state.focus.get(index).cloned(),
                state.home.as_deref(),
                now,
                view.clone(),
                colors,
            ));
        }
        panel.child(rows)
    };

    div()
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(header)
        .child(panel)
}

/// The line under the lists: how projects and Recent differ.
pub(crate) fn render_footnote(colors: ThemeColors) -> impl IntoElement {
    div()
        .w_full()
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child(ui::t!("projects.welcome.footnote"))
}

#[allow(clippy::too_many_arguments)]
fn project_row(
    index: usize,
    project: &ProjectRecord,
    aggregate: Option<Aggregate>,
    last: bool,
    focus: Option<FocusHandle>,
    home: Option<&std::path::Path>,
    now: u64,
    view: WeakEntity<WelcomeView>,
    colors: ThemeColors,
) -> impl IntoElement {
    let id = project.id.clone();
    let place: SharedString = match project_where(project, home) {
        ProjectWhere::Folder(folder) => folder.into(),
        ProjectWhere::Locations(n) => {
            ui::i18n::t_count("projects.welcome.locations", n as u64, &[])
        }
    };
    let tip = project.open_target().map(|target| {
        ui::t!(
            "projects.welcome.open_tip",
            name = project.name,
            repo = crate::welcome::recent_name(target)
        )
    });

    let (open_id, key_id, menu_id) = (id.clone(), id.clone(), id.clone());
    let (remove_id, menu_key_id) = (id.clone(), id.clone());
    let (open_view, key_view, menu_view) = (view.clone(), view.clone(), view.clone());
    let (remove_view, menu_key_view) = (view.clone(), view);
    // Where the row was painted: the keyboard menu opens under it.
    let painted = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let paint_slot = painted.clone();
    let mut row = div()
        .id(ElementId::named_usize("project-row", index))
        .debug_selector(move || format!("project-row-{index}"))
        .relative()
        .w_full()
        .h(px(ROW_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .px(px(12.))
        .bg(transparent_black())
        .cursor_pointer()
        .hover(move |style| style.bg(colors.hover))
        .on_click(move |_: &ClickEvent, window, cx| {
            let id = open_id.clone();
            open_view
                .update(cx, |view, cx| view.projects.open(&id, window, cx))
                .ok();
        })
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                let (id, position) = (menu_id.clone(), event.position);
                menu_view
                    .update(cx, |view, cx| {
                        view.projects.open_menu(&id, position, false, window, cx)
                    })
                    .ok();
            },
        );
    if let Some(focus) = focus {
        row = row
            .track_focus(&focus)
            .focus(move |style| style.bg(colors.selection))
            .on_action(move |_: &ui::actions::Confirm, window, cx| {
                let id = key_id.clone();
                key_view
                    .update(cx, |view, cx| view.projects.open(&id, window, cx))
                    .ok();
            })
            // Del and Shift+F10 / Menu act on this project, not on the Recent
            // list behind it: handling them here stops them going on.
            .on_action(move |_: &crate::welcome::RemoveSelected, window, cx| {
                let id = remove_id.clone();
                remove_view
                    .update(cx, |view, cx| view.projects.confirm_remove(&id, window, cx))
                    .ok();
            })
            .on_action(move |_: &crate::welcome::OpenRowMenu, window, cx| {
                let id = menu_key_id.clone();
                let bounds = painted.get();
                // Past the icon, level with the name.
                let position = gpui::point(bounds.left() + px(48.), bounds.bottom());
                menu_key_view
                    .update(cx, |view, cx| {
                        view.projects.open_menu(&id, position, true, window, cx)
                    })
                    .ok();
            });
    }
    if let Some(tip) = tip {
        row = row.tooltip(Tooltip::text(tip));
    }
    if !last {
        row = row.border_b_1().border_color(colors.border);
    }

    row.child(
        canvas(
            |bounds, _, _| bounds,
            move |_, bounds, _, _| paint_slot.set(bounds),
        )
        .absolute()
        .inset_0(),
    )
    .child(
        div()
            .w(px(24.))
            .flex_none()
            .flex()
            .items_center()
            .child(Icon::new(IconName::Box).size(px(16.)).color(colors.accent)),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(FS_BASE)
                    .text_color(colors.text)
                    .child(project.name.clone()),
            )
            .child(
                div()
                    .truncate()
                    .font_family(FONT_MONO)
                    .text_size(MONO)
                    .text_color(colors.muted)
                    .child(place),
            ),
    )
    .child(
        div()
            .w(px(COUNT_W))
            .flex_none()
            .truncate()
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(ui::i18n::t_count(
                "projects.welcome.repos",
                project.repos.len() as u64,
                &[],
            )),
    )
    .child(aggregate_cell(index, aggregate, colors))
    .child(
        div()
            .w(px(WHEN_W))
            .flex_none()
            .text_size(FS_SM)
            .text_color(colors.muted)
            .text_right()
            .child(relative_time(now, project.last_opened)),
    )
}

/// What the aggregate column says about a project, once every repository of it
/// was answered (read, missing or not a repository); `None` while some answer
/// is still to come. Repositories that could not be read are counted in
/// [`Aggregate::unreadable`], so the cell is never blank for them.
pub(crate) fn project_aggregate(
    project: &ProjectRecord,
    status: &ProjectStatus,
) -> Option<Aggregate> {
    let statuses: Vec<&crate::project_status::RepoStatus> = project
        .repos
        .iter()
        .map(|repo| status.status(&repo.path))
        .collect::<Option<_>>()?;
    (!statuses.is_empty()).then(|| aggregate(statuses))
}

/// The parts of the aggregate line: "3 with changes", "↓5 to pull", "↑1 to push",
/// only the non-zero ones, each with its tooltip.
pub(crate) fn aggregate_parts(
    aggregate: &Aggregate,
) -> Vec<(AggregatePart, SharedString, SharedString)> {
    let mut parts = Vec::new();
    if aggregate.with_changes > 0 {
        parts.push((
            AggregatePart::Changes,
            ui::t!("projects.welcome.agg.changes", n = aggregate.with_changes),
            ui::t!("projects.welcome.agg.changes_tip"),
        ));
    }
    if aggregate.to_pull > 0 {
        parts.push((
            AggregatePart::Pull,
            ui::t!("projects.welcome.agg.pull", n = aggregate.to_pull),
            ui::t!("projects.welcome.agg.pull_tip"),
        ));
    }
    if aggregate.to_push > 0 {
        parts.push((
            AggregatePart::Push,
            ui::t!("projects.welcome.agg.push", n = aggregate.to_push),
            ui::t!("projects.welcome.agg.push_tip"),
        ));
    }
    if aggregate.unreadable > 0 {
        parts.push((
            AggregatePart::Missing,
            ui::i18n::t_count(
                "projects.welcome.agg.missing",
                aggregate.unreadable as u64,
                &[],
            ),
            ui::t!("projects.hint.missing"),
        ));
    }
    parts
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AggregatePart {
    Changes,
    Pull,
    Push,
    /// Folders that could not be read.
    Missing,
}

/// The aggregate column of a project row.
fn aggregate_cell(
    index: usize,
    aggregate: Option<Aggregate>,
    colors: ThemeColors,
) -> impl IntoElement {
    let cell = div()
        .id(ElementId::named_usize("project-agg", index))
        .debug_selector(move || format!("project-agg-{index}"))
        // As wide as its words, never narrower than the design's column: the
        // name column (the only one that truncates) gives way first.
        .min_w(px(AGGREGATE_W))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .whitespace_nowrap()
        .text_size(FS_SM)
        .text_color(colors.muted);
    let Some(aggregate) = aggregate else {
        return cell;
    };
    if aggregate.is_clean() {
        return cell
            .child(Icon::new(IconName::Check).size(px(12.)).color(colors.muted))
            .child(ui::t!("projects.welcome.agg.clean"));
    }
    let mut cell = cell;
    for (position, (part, text, tip)) in aggregate_parts(&aggregate).into_iter().enumerate() {
        let chip = div()
            .id(ElementId::NamedInteger(
                format!("project-agg-{index}").into(),
                position as u64,
            ))
            .flex()
            .items_center()
            .gap(px(3.))
            .tooltip(Tooltip::text(tip));
        cell = cell.child(match part {
            AggregatePart::Changes => chip
                .text_color(colors.warning)
                .child(
                    Icon::new(IconName::Edit)
                        .size(px(12.))
                        .color(colors.warning),
                )
                .child(text),
            // A glyph and words: the warning does not rest on the colour.
            AggregatePart::Missing => chip
                .text_color(colors.warning)
                .child(
                    Icon::new(IconName::Warn)
                        .size(px(12.))
                        .color(colors.warning),
                )
                .child(text),
            AggregatePart::Pull | AggregatePart::Push => chip.child(text),
        });
    }
    cell
}

/// Asks whether to remove the project `id` (named `name`); on a yes the record
/// goes, `last_project` is forgotten when it was this one, a toast says so and
/// `after` runs. Shared by the Welcome row menu and the project window's menu.
pub(crate) fn confirm_remove_project(
    id: String,
    name: String,
    after: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    crate::confirm_dialog::open(
        ui::t!("projects.remove.title"),
        ui::t!("projects.remove.body", name = name),
        ui::t!("projects.remove.primary"),
        move |window, cx| {
            let mut removed = None;
            crate::update_settings(cx, |settings| {
                removed = remove_project(&mut settings.projects, &id);
                if settings.last_project.as_deref() == Some(id.as_str()) {
                    settings.last_project = None;
                }
            });
            after(window, cx);
            if let Some(project) = removed {
                toast::show(
                    ToastKind::Info,
                    ui::t!("projects.remove.toast", name = project.name),
                    window,
                    cx,
                );
            }
        },
        window,
        cx,
    );
}

/// The Rename dialog's state.
pub(crate) struct RenameDialog {
    layer: Option<overlay::LayerId>,
    host: Option<Entity<DialogHost>>,
    id: String,
    name: Entity<TextInput>,
    /// Runs once the project was renamed (the owner re-reads the settings).
    after: Rc<dyn Fn(&mut App)>,
    name_focus: FocusHandle,
    cancel_focus: FocusHandle,
    primary_focus: FocusHandle,
    _subscription: Subscription,
}

impl RenameDialog {
    fn name_result(&self, cx: &App) -> Result<String, crate::projects::NameError> {
        let name = self.name.read(cx).text().to_owned();
        with_projects(cx, |projects| {
            validate_project_name(projects, &name, Some(&self.id))
        })
    }

    pub(crate) fn layer_gone(&self, window: &Window, cx: &App) -> bool {
        match self.layer {
            Some(layer) => overlay::layer_view(layer, window, cx).is_none(),
            None => true,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(name) = self.name_result(cx) else {
            return;
        };
        let id = self.id.clone();
        let mut renamed = false;
        crate::update_settings(cx, |settings| {
            renamed = rename_project(&mut settings.projects, &id, &name).is_ok();
        });
        if !renamed {
            return;
        }
        self.close(window, cx);
        (self.after)(cx);
        toast::show(
            ToastKind::Ok,
            ui::t!("projects.rename.toast", name = name),
            window,
            cx,
        );
    }
}

pub(crate) fn open_rename(
    id: String,
    current: String,
    after: Rc<dyn Fn(&mut App)>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<RenameDialog> {
    let dialog = cx.new(|cx| {
        let name = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder(ui::t!("projects.name.placeholder"), cx);
            input.set_text(current, cx);
            input.select_all(cx);
            input
        });
        let name_focus = name.read(cx).focus_handle().clone();
        let subscription = cx.subscribe(
            &name,
            |this: &mut RenameDialog, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed(_)) {
                    let error = this.name_result(cx).is_err();
                    this.name.update(cx, |input, cx| input.set_error(error, cx));
                    if let Some(host) = &this.host {
                        host.update(cx, |_, cx| cx.notify());
                    }
                    cx.notify();
                }
            },
        );
        RenameDialog {
            layer: None,
            host: None,
            id,
            name,
            after,
            name_focus,
            cancel_focus: cx.focus_handle().tab_stop(true),
            primary_focus: cx.focus_handle().tab_stop(true),
            _subscription: subscription,
        }
    });
    let state = dialog.downgrade();
    let (layer, host) = dialog::open_with_view(window, cx, move |_, cx| match state.upgrade() {
        Some(state) => build_rename(&state, cx),
        None => Dialog::new(ui::t!("projects.rename.title")).icon(IconName::Edit),
    });
    dialog.update(cx, |dialog, _| {
        dialog.layer = Some(layer);
        dialog.host = Some(host);
    });
    dialog
}

fn build_rename(state: &Entity<RenameDialog>, cx: &App) -> Dialog {
    let colors = cx.theme().colors;
    let dialog = state.read(cx);
    let result = dialog.name_result(cx);
    let error = result.as_ref().err().copied().map(name_error_text);

    let cancel = {
        let state = state.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.close(window, cx));
        }
    };
    let submit = {
        let state = state.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.submit(window, cx));
        }
    };
    let on_default = {
        let state = state.clone();
        move |window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.submit(window, cx));
        }
    };

    let body = field_shell(
        ui::t!("projects.name.label"),
        true,
        dialog.name.clone(),
        error,
        None,
        colors,
    );
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("rename-cancel")
                .label(ui::t!("dialogs.common.cancel"))
                .min_width(px(72.))
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(cancel),
        )
        .child(
            Button::primary("rename-primary")
                .label(ui::t!("projects.rename.primary"))
                .min_width(px(72.))
                .disabled(result.is_err())
                .focus_handle(dialog.primary_focus.clone())
                .on_click(submit),
        );

    Dialog::new(ui::t!("projects.rename.title"))
        .icon(IconName::Edit)
        .width(px(440.))
        .compact_body()
        .body(body)
        .footer(footer)
        .focus_order(vec![
            DialogFocus::input(dialog.name_focus.clone()),
            DialogFocus::control(dialog.cancel_focus.clone()),
            DialogFocus::control(dialog.primary_focus.clone()),
        ])
        .autofocus(dialog.name_focus.clone())
        .default_button(dialog.primary_focus.clone())
        .on_default(on_default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::ProjectRepo;

    fn record(id: &str, name: &str, opened: u64) -> ProjectRecord {
        ProjectRecord {
            id: id.to_owned(),
            name: name.to_owned(),
            folder: Some(PathBuf::from(format!("/w/{name}"))),
            repos: vec![
                ProjectRepo {
                    path: PathBuf::from(format!("/w/{name}/api")),
                },
                ProjectRepo {
                    path: PathBuf::from(format!("/w/{name}/web")),
                },
            ],
            last_repo: None,
            last_opened: opened,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        }
    }

    fn open_welcome(
        cx: &mut gpui::TestAppContext,
        projects: Vec<ProjectRecord>,
    ) -> gpui::VisualTestContext {
        cx.update(|cx| {
            cx.set_global(crate::AppSettings {
                path: None,
                settings: crate::settings::Settings {
                    projects,
                    ..Default::default()
                },
                save_in_flight: false,
                dirty: false,
            });
        });
        let (cx, _) = crate::test_support::open_workspace(crate::test_support::git(), cx);
        cx
    }

    fn stored(cx: &mut gpui::VisualTestContext) -> Vec<ProjectRecord> {
        cx.update(|_, cx| with_projects(cx, <[ProjectRecord]>::to_vec))
    }

    #[gpui::test]
    fn the_section_lists_the_seeded_projects_most_recent_first(cx: &mut gpui::TestAppContext) {
        let mut cx = open_welcome(
            cx,
            vec![record("p1", "older", 100), record("p2", "newer", 900)],
        );
        assert!(cx.debug_bounds("projects-empty").is_none());
        let first = cx.debug_bounds("project-row-0").expect("the first row");
        let second = cx.debug_bounds("project-row-1").expect("the second row");
        assert!(first.origin.y < second.origin.y);
        assert_eq!(first.size.height, px(ROW_H));
        assert!(cx.debug_bounds("project-row-2").is_none());
        assert!(cx.debug_bounds("recent-filter").is_some(), "Recent stays");
    }

    /// At the 960x620 test window, with the activity card on, two projects and
    /// five recent repositories: the column scrolls and Recent keeps its rows.
    #[gpui::test]
    fn recent_keeps_its_rows_beside_the_activity_card_and_projects(cx: &mut gpui::TestAppContext) {
        let recent: Vec<crate::settings::RecentRepo> = (0..5)
            .map(|i| crate::settings::RecentRepo {
                path: PathBuf::from(format!("/nonexistent-recent/r{i}")),
                last_opened: 100 - i,
            })
            .collect();
        cx.update(|cx| {
            cx.set_global(crate::AppSettings {
                path: None,
                settings: crate::settings::Settings {
                    projects: vec![record("p1", "older", 100), record("p2", "newer", 900)],
                    recent,
                    show_activity: true,
                    ..Default::default()
                },
                save_in_flight: false,
                dirty: false,
            });
        });
        let (mut cx, _) = crate::test_support::open_workspace(crate::test_support::git(), cx);
        cx.run_until_parked();
        let rows: Vec<_> = (0..4)
            .map(|i| {
                let selector: &'static str = Box::leak(format!("recent-row-{i}").into_boxed_str());
                cx.debug_bounds(selector)
            })
            .collect();
        let first = rows[0].expect("the first recent row is laid out");
        assert_eq!(first.size.height, px(ROW_H));
        let window = cx.update(|window, _| window.viewport_size());
        assert!(
            first.bottom() <= window.height,
            "the first recent row is below the fold: {first:?}"
        );
        for (i, row) in rows.iter().enumerate().skip(1) {
            let row = row.unwrap_or_else(|| panic!("recent row {i} was squeezed out"));
            assert_eq!(row.size.height, px(ROW_H));
        }
        // The first row can be clicked: it selects and (being unavailable) is only checked.
        cx.simulate_click(first.center(), gpui::Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn without_projects_there_is_no_section_and_the_left_button_opens_the_dialog(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut cx = open_welcome(cx, Vec::new());
        assert!(cx.debug_bounds("projects-list").is_none());
        assert!(cx.debug_bounds("project-row-0").is_none());
        assert!(cx.debug_bounds("proj-checklist").is_none());
        assert!(cx.debug_bounds("new-project-body").is_none());
        let button = cx
            .debug_bounds("welcome-new-project")
            .expect("the left column has New project…");
        cx.simulate_click(button.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("new-project-body").is_some(),
            "the button did not open the New project dialog"
        );
    }

    #[gpui::test]
    fn remove_asks_first_and_then_deletes_the_project(cx: &mut gpui::TestAppContext) {
        let mut cx = open_welcome(
            cx,
            vec![record("p1", "older", 100), record("p2", "newer", 900)],
        );
        // The first row is "newer" (opened last).
        cx.update(|window, cx| {
            let view = welcome_view(window, cx);
            view.update(cx, |view, cx| {
                view.projects.confirm_remove("p2", window, cx)
            });
        });
        cx.run_until_parked();
        assert_eq!(
            stored(&mut cx).len(),
            2,
            "nothing is removed before the confirmation"
        );

        cx.update(crate::confirm_dialog::confirm_last_for_test);
        cx.run_until_parked();
        let left = stored(&mut cx);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "p1");
        assert!(cx.debug_bounds("project-row-0").is_some());
        assert!(cx.debug_bounds("project-row-1").is_none());
    }

    /// The welcome window with two Recent entries (the first is the cursor row)
    /// and the project `p1`; the project's row has the keyboard.
    fn open_with_recent_and_a_focused_project(
        cx: &mut gpui::TestAppContext,
    ) -> (gpui::VisualTestContext, Entity<Workspace>) {
        cx.update(|cx| {
            cx.set_global(crate::AppSettings {
                path: None,
                settings: crate::settings::Settings {
                    projects: vec![record("p1", "only", 100)],
                    recent: ["a", "b"]
                        .iter()
                        .enumerate()
                        .map(|(i, name)| crate::settings::RecentRepo {
                            path: PathBuf::from(format!("/nonexistent-recent/{name}")),
                            last_opened: 50 - i as u64,
                        })
                        .collect(),
                    ..Default::default()
                },
                save_in_flight: false,
                dirty: false,
            });
        });
        let (mut cx, workspace) =
            crate::test_support::open_workspace(crate::test_support::git(), cx);
        cx.run_until_parked();
        cx.update(|window, cx| {
            let view = welcome_view(window, cx);
            let focus = view.read(cx).projects.focus[0].clone();
            window.focus(&focus, cx);
        });
        (cx, workspace)
    }

    fn recent_len(cx: &mut gpui::VisualTestContext) -> usize {
        cx.update(|_, cx| cx.global::<crate::AppSettings>().settings.recent.len())
    }

    #[gpui::test]
    fn del_on_a_focused_project_row_removes_the_project_not_a_recent_entry(
        cx: &mut gpui::TestAppContext,
    ) {
        let (mut cx, _workspace) = open_with_recent_and_a_focused_project(cx);
        assert_eq!(recent_len(&mut cx), 2);
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::welcome::RemoveSelected), cx)
        });
        cx.run_until_parked();
        assert_eq!(recent_len(&mut cx), 2, "Recent lost its selected entry");
        assert_eq!(
            stored(&mut cx).len(),
            1,
            "removal waits for the confirmation"
        );
        cx.update(crate::confirm_dialog::confirm_last_for_test);
        cx.run_until_parked();
        assert!(stored(&mut cx).is_empty(), "the project was removed");
        assert_eq!(recent_len(&mut cx), 2);
    }

    #[gpui::test]
    fn the_menu_key_on_a_project_row_opens_the_projects_menu(cx: &mut gpui::TestAppContext) {
        let (mut cx, workspace) = open_with_recent_and_a_focused_project(cx);
        cx.update(|window, cx| window.dispatch_action(Box::new(crate::welcome::OpenRowMenu), cx));
        cx.run_until_parked();
        assert_eq!(
            cx.update(|window, cx| overlay::layer_count(window, cx)),
            1,
            "one menu opened"
        );
        // The project menu's first item is Open: Enter opens the project. The
        // Recent row's menu would have opened (or tried to open) a repository.
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.run_until_parked();
        assert!(
            workspace.read_with(&cx, |w, _| w.welcome_for_test().is_none()),
            "the project did not open"
        );
        assert!(workspace.read_with(&cx, |w, _| w.repository_for_test().is_none()));
    }

    #[gpui::test]
    fn rename_keeps_the_id_and_refuses_a_taken_name(cx: &mut gpui::TestAppContext) {
        let mut cx = open_welcome(
            cx,
            vec![record("p1", "older", 100), record("p2", "newer", 900)],
        );
        let dialog = cx.update(|window, cx| {
            let view = welcome_view(window, cx);
            view.update(cx, |view, cx| {
                view.projects.open_rename_dialog("p1", window, cx);
                view.projects.rename_dialog.clone().expect("the dialog")
            })
        });
        cx.run_until_parked();
        let set = |cx: &mut gpui::VisualTestContext, text: &str| {
            let input = dialog.read_with(cx, |dialog, _| dialog.name.clone());
            input.update(cx, |input, cx| input.set_text(text, cx));
            cx.run_until_parked();
        };
        assert!(cx.update(|_, cx| dialog.read(cx).name_result(cx)).is_ok());
        set(&mut cx, "NEWER");
        assert!(cx.update(|_, cx| dialog.read(cx).name_result(cx)).is_err());
        set(&mut cx, "  OLDER ");
        assert_eq!(
            cx.update(|_, cx| dialog.read(cx).name_result(cx)),
            Ok("OLDER".to_owned()),
            "the project's own name is fine, in any case"
        );
        set(&mut cx, "site");
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.submit(window, cx)));
        cx.run_until_parked();
        let projects = stored(&mut cx);
        let renamed = projects.iter().find(|p| p.id == "p1").expect("same id");
        assert_eq!(renamed.name, "site");
    }

    fn commit_all(repo: &std::path::Path) {
        std::fs::write(repo.join("a.txt"), "one").expect("write");
        for args in [&["add", "-A"][..], &["commit", "-q", "-m", "one"]] {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .output()
                .expect("git runs");
            assert!(out.status.success());
        }
    }

    #[gpui::test]
    fn the_aggregate_column_counts_the_dirty_repositories(cx: &mut gpui::TestAppContext) {
        use crate::test_support::TempRepo;
        let (dirty, clean) = (TempRepo::new("agg-dirty"), TempRepo::new("agg-clean"));
        commit_all(dirty.path());
        commit_all(clean.path());
        dirty.make_dirty();
        let mut project = record("p1", "agg", 100);
        project.repos = vec![
            ProjectRepo {
                path: dirty.path().to_path_buf(),
            },
            ProjectRepo {
                path: clean.path().to_path_buf(),
            },
        ];
        let mut cx = open_welcome(cx, vec![project]);
        for _ in 0..4 {
            cx.run_until_parked();
        }
        let aggregate = cx.update(|window, cx| {
            welcome_view(window, cx)
                .read(cx)
                .projects
                .aggregate_of("p1", cx)
        });
        let aggregate = aggregate.expect("both repositories were read");
        assert_eq!(
            aggregate,
            Aggregate {
                with_changes: 1,
                to_pull: 0,
                to_push: 0,
                unreadable: 0
            }
        );
        let texts: Vec<String> = aggregate_parts(&aggregate)
            .into_iter()
            .map(|(_, text, _)| text.to_string())
            .collect();
        assert_eq!(texts, ["1 with changes"]);
        assert!(cx.debug_bounds("project-agg-0").is_some());
    }

    #[test]
    fn only_the_non_zero_parts_of_an_aggregate_are_listed() {
        let texts = |aggregate: Aggregate| -> Vec<String> {
            aggregate_parts(&aggregate)
                .into_iter()
                .map(|(_, text, _)| text.to_string())
                .collect()
        };
        assert_eq!(
            texts(Aggregate {
                with_changes: 3,
                to_pull: 5,
                to_push: 1,
                unreadable: 2
            }),
            [
                "3 with changes",
                "↓5 to pull",
                "↑1 to push",
                "2 folders missing"
            ]
        );
        assert_eq!(
            texts(Aggregate {
                with_changes: 0,
                to_pull: 0,
                to_push: 2,
                unreadable: 1
            }),
            ["↑2 to push", "1 folder missing"]
        );
        assert!(texts(Aggregate::default()).is_empty());
    }

    fn welcome_view(window: &Window, cx: &App) -> Entity<WelcomeView> {
        let workspace = window.root::<Workspace>().flatten().expect("workspace");
        workspace
            .read(cx)
            .welcome_for_test()
            .expect("the welcome view")
    }
}
