//! The project Overview: one table row per repository (branch, local changes,
//! ahead/behind, last fetch, last commit, state) and, below it, the local
//! changes of every repository grouped by repository.
//!
//! It is a session-level view: the [`ProjectSession`](crate::project_session::ProjectSession)
//! owns the entity and the repository views show it in their centre while it
//! is active. The numbers come from [`ProjectStatus`]; the select column and
//! the Fetch / Pull / Push buttons start bulk runs, whose states fill the
//! State column.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription, Window,
};

use ui::metrics::{FONT_MONO, FS_LG, FS_MD, FS_SM, FS_XS, R_MD};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{Button, Checkbox, Icon, IconName, ScrollArea, Tooltip};

use crate::format::relative_time;
use crate::history_view::unix_now;
use crate::project_bulk::{spinning_icon, BulkKind, BulkView, CellState, RepoOutcome};
use crate::project_panel::{
    changes_tip, sync_tip, BulkFn, FoundBanner, ProjectActionFn, RepoMenuFn,
};
use crate::project_status::{ProjectStatus, RepoInfo, RepoStatus};
use crate::worktree_glyphs::{ahead_behind_glyph, changes_glyph};

/// The widths of the fixed columns (the others share what is left).
const CHANGES_W: f32 = 72.;
const SYNC_W: f32 = 64.;
const FETCH_W: f32 = 84.;
const STATE_W: f32 = 200.;
/// The select column.
const CHECK_W: f32 = 18.;
/// The file rows of the changes list are indented under the group header.
const FILE_INDENT: f32 = 36.;

/// Most changed files one repository's group lists; the rest is "+N more".
const GROUP_FILES_MAX: usize = 50;

/// How many of `total` changed files a group lists, and how many it leaves out.
fn group_split(total: usize) -> (usize, usize) {
    let shown = total.min(GROUP_FILES_MAX);
    (shown, total - shown)
}

/// What the local changes section says when no repository has changes.
#[derive(Debug, PartialEq, Eq)]
enum CleanNote {
    /// Some repository is still being read: nothing is said yet.
    Pending,
    /// Every repository was read and none has changes.
    Clean,
    /// This many folders could not be read: the project is not known clean.
    Unread(usize),
}

fn clean_note<'a>(statuses: impl IntoIterator<Item = Option<&'a RepoStatus>>) -> CleanNote {
    let mut unread = 0;
    for status in statuses {
        match status {
            None => return CleanNote::Pending,
            Some(RepoStatus::Ok(_)) => {}
            Some(RepoStatus::Missing | RepoStatus::NotARepository) => unread += 1,
        }
    }
    if unread == 0 {
        CleanNote::Clean
    } else {
        CleanNote::Unread(unread)
    }
}

/// Opens a repository at its History.
pub(crate) type OpenHistoryFn = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;
/// Opens a repository at its Changes view with a file selected.
pub(crate) type OpenFileFn = Rc<dyn Fn(PathBuf, String, &mut Window, &mut App)>;

/// One repository of the project, as the table lists it.
#[derive(Clone)]
pub(crate) struct OverviewRepo {
    pub path: PathBuf,
    pub name: SharedString,
}

/// What the session tells the Overview about the project.
#[derive(Clone)]
pub(crate) struct OverviewData {
    pub name: SharedString,
    /// The folder the project was scanned from, `~`-shortened, or "N locations".
    pub place: SharedString,
    pub repos: Vec<OverviewRepo>,
    pub open_history: OpenHistoryFn,
    pub open_file: OpenFileFn,
    /// The bulk run in progress and the states of the last ones.
    pub bulk: BulkView,
    pub run_bulk: BulkFn,
    pub repo_menu: RepoMenuFn,
    /// The rescan banner, shown here when the tab layout has no panel.
    pub found: Option<FoundBanner>,
    pub project_action: ProjectActionFn,
}

pub(crate) struct ProjectOverview {
    data: Option<OverviewData>,
    status: Entity<ProjectStatus>,
    /// The clicked row (a plain click selects, a double click opens).
    selected: Option<PathBuf>,
    /// The repositories whose checkbox is on: what a bulk run is limited to
    /// when it is a proper subset of the project.
    checked: HashSet<PathBuf>,
    /// The groups of the changes list that are folded.
    closed: HashSet<PathBuf>,
    scroll: ScrollHandle,
    _status: Subscription,
}

impl ProjectOverview {
    pub(crate) fn new(status: Entity<ProjectStatus>, cx: &mut Context<Self>) -> Self {
        let observer = cx.observe(&status, |_, _, cx| cx.notify());
        Self {
            data: None,
            status,
            selected: None,
            checked: HashSet::new(),
            closed: HashSet::new(),
            scroll: ScrollHandle::new(),
            _status: observer,
        }
    }

    /// Replaces what the table lists (a rename, repositories added or removed).
    pub(crate) fn set_data(&mut self, data: OverviewData, cx: &mut Context<Self>) {
        if let Some(selected) = &self.selected {
            if !data.repos.iter().any(|repo| repo.path == *selected) {
                self.selected = None;
            }
        }
        self.checked
            .retain(|path| data.repos.iter().any(|repo| repo.path == *path));
        self.data = Some(data);
        cx.notify();
    }

    /// The checked repositories, in the table's order.
    #[cfg(test)]
    pub(crate) fn checked_for_test(&self) -> Vec<PathBuf> {
        self.data
            .iter()
            .flat_map(|data| data.repos.iter())
            .filter(|repo| self.checked.contains(&repo.path))
            .map(|repo| repo.path.clone())
            .collect()
    }

    /// Checks (or unchecks) a repository, as its checkbox does.
    #[cfg(test)]
    pub(crate) fn toggle_checked_for_test(
        &mut self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) {
        self.toggle_checked(path, cx);
    }

    fn toggle_checked(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        if !self.checked.remove(path) {
            self.checked.insert(path.to_path_buf());
        }
        cx.notify();
    }

    /// The header checkbox: everything runnable on, or everything off when it
    /// already was.
    fn toggle_all(&mut self, runnable: &[PathBuf], cx: &mut Context<Self>) {
        let all = !runnable.is_empty() && runnable.iter().all(|path| self.checked.contains(path));
        self.checked.clear();
        if !all {
            self.checked.extend(runnable.iter().cloned());
        }
        cx.notify();
    }

    /// The labels of the three bulk buttons as they read now, for tests.
    #[cfg(test)]
    pub(crate) fn button_labels_for_test(&self, cx: &App) -> Vec<String> {
        let Some(data) = self.data.as_ref() else {
            return Vec::new();
        };
        let runnable = self.runnable(data, self.status.read(cx));
        let (selected, _) = self.selection(&runnable);
        [BulkKind::Fetch, BulkKind::Pull, BulkKind::Push]
            .map(|kind| kind.button_label(selected).to_string())
            .to_vec()
    }

    /// The repositories a run can take: those whose folder is not missing.
    fn runnable(&self, data: &OverviewData, status: &ProjectStatus) -> Vec<PathBuf> {
        data.repos
            .iter()
            .filter(|repo| !matches!(status.status(&repo.path), Some(RepoStatus::Missing)))
            .map(|repo| repo.path.clone())
            .collect()
    }

    /// `(Some(n), ids)` when the checked repositories are a non-empty proper
    /// subset of `runnable` (the run is limited to them), else `(None, [])`.
    fn selection(&self, runnable: &[PathBuf]) -> (Option<usize>, Vec<PathBuf>) {
        let chosen: Vec<PathBuf> = runnable
            .iter()
            .filter(|path| self.checked.contains(*path))
            .cloned()
            .collect();
        if chosen.is_empty() || chosen.len() == runnable.len() {
            (None, Vec::new())
        } else {
            (Some(chosen.len()), chosen)
        }
    }

    #[cfg(test)]
    pub(crate) fn selected_for_test(&self) -> Option<&PathBuf> {
        self.selected.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn is_closed_for_test(&self, path: &std::path::Path) -> bool {
        self.closed.contains(path)
    }
}

/// A column that takes `weight` shares of the free width, at least `min` wide.
fn flexible(cell: Div, weight: f32, min: f32) -> Div {
    cell.flex_basis(px(0.))
        .flex_grow(weight)
        .flex_shrink(1.)
        .min_w(px(min))
}

/// A column of a fixed width.
fn fixed(cell: Div, width: f32) -> Div {
    cell.w(px(width)).flex_none()
}

fn dash(colors: ThemeColors) -> Div {
    div()
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child("\u{2014}")
}

/// The unix seconds of a file system time.
fn unix_secs(time: std::time::SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

/// The colour and tooltip of a changed file's status letter.
fn status_letter(status: char, colors: ThemeColors) -> (&'static str, Hsla, SharedString) {
    match status {
        'M' => (
            "M",
            colors.st_modified,
            ui::t!("projects.overview.st.modified"),
        ),
        'A' => ("A", colors.st_added, ui::t!("projects.overview.st.added")),
        'D' => (
            "D",
            colors.st_deleted,
            ui::t!("projects.overview.st.deleted"),
        ),
        'R' => (
            "R",
            colors.st_renamed,
            ui::t!("projects.overview.st.renamed"),
        ),
        'U' => (
            "U",
            colors.st_conflict,
            ui::t!("projects.overview.st.conflicted"),
        ),
        _ => (
            "U",
            colors.st_untracked,
            ui::t!("projects.overview.st.untracked"),
        ),
    }
}

impl Render for ProjectOverview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let row_height = cx.theme().row_height;
        let Some(data) = self.data.clone() else {
            return div().size_full().bg(colors.bg).into_any_element();
        };
        let now = unix_now();
        let status = self.status.read(cx);
        let runnable = self.runnable(&data, status);
        let (selected_count, selected_ids) = self.selection(&runnable);
        let busy = data.bulk.busy();
        let buttons = [BulkKind::Fetch, BulkKind::Pull, BulkKind::Push].map(|kind| {
            let run = data.run_bulk.clone();
            let ids = selected_count.map(|_| selected_ids.clone());
            let id = match kind {
                BulkKind::Fetch => "overview-fetch-all",
                BulkKind::Pull => "overview-pull-all",
                BulkKind::Push => "overview-push-all",
            };
            let button = Button::new(id)
                .icon(kind.icon())
                .label(kind.button_label(selected_count))
                .disabled(busy)
                .on_click(move |_, window, cx| run(kind, ids.clone(), window, cx));
            div().debug_selector(move || id.to_owned()).child(if busy {
                button.tooltip(ui::t!("projects.bulk.skip.busy"))
            } else {
                button
            })
        });

        let header = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(Icon::new(IconName::Box).size(px(20.)).color(colors.accent))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(FS_LG)
                            .font_weight(FontWeight::BOLD)
                            .child(data.name.clone()),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .child(ui::t!(
                                "projects.overview.subtitle",
                                where = data.place.clone(),
                                repos = ui::i18n::t_count(
                                    "projects.welcome.repos",
                                    data.repos.len() as u64,
                                    &[]
                                )
                            )),
                    ),
            )
            .child(div().flex_1())
            .child(div().flex().items_center().gap(px(8.)).children(buttons));

        let head_cell = |label: SharedString| {
            div()
                .truncate()
                .child(label.to_uppercase())
                .into_any_element()
        };
        let head = div()
            .id("overview-head")
            .w_full()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(10.))
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.sidebar)
            .text_size(FS_XS)
            .text_color(colors.muted)
            .child({
                let all =
                    !runnable.is_empty() && runnable.iter().all(|path| self.checked.contains(path));
                let some = runnable.iter().any(|path| self.checked.contains(path));
                let weak = cx.weak_entity();
                let toggle_runnable = runnable.clone();
                check_cell(
                    "overview-select-all",
                    ui::t!("projects.bulk.select_all"),
                    all,
                    some && !all,
                    runnable.is_empty(),
                    move |_, cx| {
                        weak.update(cx, |this, cx| this.toggle_all(&toggle_runnable, cx))
                            .ok();
                    },
                )
            })
            .child(
                flexible(div(), 0.8, 70.)
                    .child(head_cell(ui::t!("projects.overview.col.repository"))),
            )
            .child(
                flexible(div(), 1.1, 90.).child(head_cell(ui::t!("projects.overview.col.branch"))),
            )
            .child(
                fixed(div(), CHANGES_W).child(head_cell(ui::t!("projects.overview.col.changes"))),
            )
            .child(
                fixed(div(), SYNC_W)
                    .id("overview-head-sync")
                    .tooltip(Tooltip::text(ui::t!("projects.overview.sync_tip")))
                    .child(head_cell(ui::t!("projects.overview.col.sync"))),
            )
            .child(
                fixed(div(), FETCH_W).child(head_cell(ui::t!("projects.overview.col.last_fetch"))),
            )
            .child(
                flexible(div(), 1.6, 110.)
                    .child(head_cell(ui::t!("projects.overview.col.last_commit"))),
            )
            .child(fixed(div(), STATE_W).child(head_cell(ui::t!("projects.overview.col.state"))));

        let count = data.repos.len();
        let mut table = div()
            .id("overview-table")
            .debug_selector(|| "overview-table".to_owned())
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .border_1()
            .border_color(colors.border)
            .rounded(R_MD)
            .bg(colors.surface)
            .overflow_hidden()
            .child(head);
        for (index, repo) in data.repos.iter().enumerate() {
            let selected = self.selected.as_ref() == Some(&repo.path);
            let open_history = data.open_history.clone();
            let (click_path, double_path) = (repo.path.clone(), repo.path.clone());
            let on_click = cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    open_history(double_path.clone(), window, cx);
                } else {
                    this.selected = Some(click_path.clone());
                    cx.notify();
                }
            });
            let missing = matches!(status.status(&repo.path), Some(RepoStatus::Missing));
            let check = {
                let weak = cx.weak_entity();
                let path = repo.path.clone();
                check_cell(
                    format!("overview-check-{index}"),
                    ui::t!("projects.bulk.select_row", name = repo.name.clone()),
                    self.checked.contains(&repo.path),
                    false,
                    missing,
                    move |_, cx| {
                        weak.update(cx, |this, cx| this.toggle_checked(&path, cx))
                            .ok();
                    },
                )
            };
            table = table.child(repo_row(
                index,
                repo,
                status.status(&repo.path),
                data.bulk.cells.get(&repo.path),
                check,
                data.repo_menu.clone(),
                selected,
                index + 1 == count,
                row_height,
                now,
                colors,
                on_click,
            ));
        }

        // Local changes of every repository.
        let dirty: Vec<(usize, &OverviewRepo, &RepoInfo)> = data
            .repos
            .iter()
            .enumerate()
            .filter_map(|(index, repo)| match status.status(&repo.path) {
                Some(RepoStatus::Ok(info)) if !info.changes.is_empty() => Some((index, repo, info)),
                _ => None,
            })
            .collect();
        let groups_count = dirty.len();
        let mut groups = div()
            .id("overview-changes")
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .border_1()
            .border_color(colors.border)
            .rounded(R_MD)
            .bg(colors.surface)
            .overflow_hidden();
        for (position, (index, repo, info)) in dirty.iter().enumerate() {
            let open = !self.closed.contains(&repo.path);
            let toggle_path = repo.path.clone();
            let toggle = cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.closed.remove(&toggle_path) {
                    this.closed.insert(toggle_path.clone());
                }
                cx.notify();
            });
            let mut group = div()
                .w_full()
                .flex()
                .flex_col()
                .when(position + 1 < groups_count, |group| {
                    group.border_b_1().border_color(colors.border)
                })
                .child(
                    div()
                        .id(ElementId::named_usize("overview-group", *index))
                        .debug_selector({
                            let index = *index;
                            move || format!("overview-group-{index}")
                        })
                        .w_full()
                        .h(row_height)
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .cursor_pointer()
                        .hover(move |style| style.bg(colors.hover))
                        .on_click(toggle)
                        .child(
                            Icon::new(if open {
                                IconName::ChevD
                            } else {
                                IconName::ChevR
                            })
                            .size(px(12.))
                            .color(colors.muted),
                        )
                        .child(Icon::new(IconName::Repo).size(px(14.)).color(colors.muted))
                        .child(div().font_weight(FontWeight::BOLD).child(repo.name.clone()))
                        .child(div().text_color(colors.muted).child(ui::i18n::t_count(
                            "projects.overview.files",
                            info.changes.len() as u64,
                            &[],
                        ))),
                );
            if open {
                let (shown, left_out) = group_split(info.changes.len());
                for (file_index, entry) in info.changes.iter().take(shown).enumerate() {
                    let (letter, color, letter_tip) = status_letter(entry.status, colors);
                    let (open_file, repo_path, file) = (
                        data.open_file.clone(),
                        repo.path.clone(),
                        entry.path.clone(),
                    );
                    let tip = ui::t!(
                        "projects.overview.file_tip",
                        file = entry.path.clone(),
                        repo = repo.name.clone()
                    );
                    let index = *index;
                    group = group.child(
                        div()
                            .id(ElementId::NamedInteger(
                                format!("overview-file-{index}").into(),
                                file_index as u64,
                            ))
                            .debug_selector(move || format!("overview-file-{index}-{file_index}"))
                            .w_full()
                            .h(row_height)
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .pl(px(FILE_INDENT))
                            .pr(px(10.))
                            .font_family(FONT_MONO)
                            .text_size(FS_SM)
                            .cursor_pointer()
                            .hover(move |style| style.bg(colors.hover))
                            .tooltip(Tooltip::text(tip))
                            .on_click(move |_, window, cx| {
                                open_file(repo_path.clone(), file.clone(), window, cx)
                            })
                            .child(
                                div()
                                    .id(ElementId::NamedInteger(
                                        format!("overview-letter-{index}").into(),
                                        file_index as u64,
                                    ))
                                    .w(px(14.))
                                    .flex_none()
                                    .text_center()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(color)
                                    .tooltip(Tooltip::text(letter_tip))
                                    .child(letter),
                            )
                            .child(div().min_w_0().truncate().child(entry.path.clone())),
                    );
                }
                if left_out > 0 {
                    // The rest is in the repository's Changes view.
                    let (open_file, repo_path, first_left) = (
                        data.open_file.clone(),
                        repo.path.clone(),
                        info.changes[shown].path.clone(),
                    );
                    let index = *index;
                    group = group.child(
                        div()
                            .id(ElementId::named_usize("overview-more", index))
                            .debug_selector(move || format!("overview-more-{index}"))
                            .w_full()
                            .h(row_height)
                            .flex()
                            .items_center()
                            .pl(px(FILE_INDENT))
                            .pr(px(10.))
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .cursor_pointer()
                            .hover(move |style| style.bg(colors.hover))
                            .on_click(move |_, window, cx| {
                                open_file(repo_path.clone(), first_left.clone(), window, cx)
                            })
                            .child(ui::i18n::t_count(
                                "projects.overview.more",
                                left_out as u64,
                                &[],
                            )),
                    );
                }
            }
            groups = groups.child(group);
        }
        let note = clean_note(data.repos.iter().map(|repo| status.status(&repo.path)));
        let changes_body = if groups_count > 0 {
            groups.into_any_element()
        } else {
            match note {
                CleanNote::Clean => div()
                    .id("overview-clean")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(FS_SM)
                    .text_color(colors.muted)
                    .child(Icon::new(IconName::Check).size(px(14.)).color(colors.muted))
                    .child(ui::t!("projects.overview.clean"))
                    .into_any_element(),
                // A glyph and words: the warning does not rest on the colour.
                CleanNote::Unread(n) => div()
                    .id("overview-unread")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_size(FS_SM)
                    .text_color(colors.warning)
                    .child(
                        Icon::new(IconName::Warn)
                            .size(px(14.))
                            .color(colors.warning),
                    )
                    .child(ui::i18n::t_count("projects.overview.unread", n as u64, &[]))
                    .into_any_element(),
                CleanNote::Pending => div().into_any_element(),
            }
        };
        let section = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(FS_MD)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(ui::t!("projects.overview.local_changes")),
                    )
                    .child(
                        div()
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .child(ui::t!("projects.overview.local_changes_sub")),
                    ),
            )
            .child(changes_body);

        div()
            .id("project-overview")
            .debug_selector(|| "project-overview".to_owned())
            .size_full()
            .min_h_0()
            .bg(colors.bg)
            .child(
                ScrollArea::new("project-overview-scroll", self.scroll.clone()).child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .pt(px(16.))
                        .px(px(20.))
                        .pb(px(20.))
                        .children(data.found.as_ref().map(|found| {
                            crate::project_panel::found_banner(
                                found,
                                data.project_action.clone(),
                                colors,
                            )
                        }))
                        .child(header)
                        .child(table)
                        .child(section),
                ),
            )
            .into_any_element()
    }
}

/// One table row.
#[allow(clippy::too_many_arguments)]
fn repo_row(
    index: usize,
    repo: &OverviewRepo,
    status: Option<&RepoStatus>,
    cell: Option<&CellState>,
    check: impl IntoElement,
    repo_menu: RepoMenuFn,
    selected: bool,
    last: bool,
    height: gpui::Pixels,
    now: u64,
    colors: ThemeColors,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let missing = matches!(status, Some(RepoStatus::Missing));
    let info = match status {
        Some(RepoStatus::Ok(info)) => Some(info),
        _ => None,
    };
    let muted_row = missing || matches!(status, Some(RepoStatus::NotARepository));
    let menu_path = repo.path.clone();

    let name = flexible(div(), 0.8, 70.)
        .flex()
        .items_center()
        .gap(px(6.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if muted_row { colors.muted } else { colors.text })
        .child(
            Icon::new(if missing {
                IconName::Warn
            } else {
                IconName::Repo
            })
            .size(px(14.))
            .color(if missing {
                colors.warning
            } else {
                colors.muted
            }),
        )
        .child(div().min_w_0().truncate().child(repo.name.clone()));

    let branch_cell = flexible(div(), 1.1, 90.)
        .flex()
        .items_center()
        .gap(px(4.))
        .font_family(FONT_MONO)
        .text_size(FS_SM)
        .text_color(if muted_row { colors.muted } else { colors.text });
    let branch = match info {
        Some(info) => {
            let label: SharedString = match &info.branch {
                Some(branch) => branch.clone().into(),
                None => ui::t!("projects.overview.detached"),
            };
            branch_cell
                .child(
                    Icon::new(IconName::Branch)
                        .size(px(12.))
                        .color(colors.muted),
                )
                .child(div().min_w_0().truncate().child(label))
        }
        None => branch_cell.child(dash(colors)),
    };

    let changes = fixed(div(), CHANGES_W).child(match info {
        Some(info) if !info.changes.is_empty() => changes_glyph(
            ElementId::named_usize("overview-changes", index),
            info.changes.len(),
            false,
            colors.warning,
            changes_tip(info.changes.len()),
        )
        .into_any_element(),
        _ => dash(colors).into_any_element(),
    });
    let sync = fixed(div(), SYNC_W).child(match info {
        Some(info) if info.ahead > 0 || info.behind > 0 => ahead_behind_glyph(
            ElementId::named_usize("overview-sync", index),
            info.ahead,
            info.behind,
            colors.muted,
            sync_tip(info.ahead, info.behind),
        )
        .into_any_element(),
        _ => dash(colors).into_any_element(),
    });
    let fetch = fixed(div(), FETCH_W)
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child(match info.and_then(|info| info.last_fetch).map(unix_secs) {
            Some(time) => relative_time(now, time),
            None => "\u{2014}".to_owned(),
        });
    let commit_cell = flexible(div(), 1.6, 110.)
        .flex()
        .gap(px(6.))
        .text_size(FS_SM);
    let commit = match info.and_then(|info| info.last_commit.as_ref()) {
        Some(commit) => commit_cell
            .child(div().min_w_0().truncate().child(commit.summary.clone()))
            .child(
                div()
                    .flex_none()
                    .text_color(colors.muted)
                    .child(relative_time(now, commit.time.max(0) as u64)),
            ),
        None => commit_cell.child(dash(colors)),
    };

    let state = state_base(index);
    let state = match status {
        // What the last bulk run did wins over the plain state, except for a
        // folder that is gone.
        _ if cell.is_some() && !missing => run_state(state, index, cell, colors),
        Some(RepoStatus::Ok(_)) => state
            .child(
                Icon::new(IconName::Check)
                    .size(px(12.))
                    .color(colors.success),
            )
            .child(ui::t!("projects.overview.state.ok")),
        Some(RepoStatus::Missing) => state
            .tooltip(Tooltip::text(ui::t!("projects.panel.missing_tip")))
            .child(
                Icon::new(IconName::Warn)
                    .size(px(12.))
                    .color(colors.warning),
            )
            .child(ui::t!("projects.overview.state.missing")),
        Some(RepoStatus::NotARepository) => state
            .child(
                Icon::new(IconName::Warn)
                    .size(px(12.))
                    .color(colors.warning),
            )
            .child(ui::t!("projects.overview.state.not_repo")),
        None => state.text_color(colors.muted).child("\u{2026}"),
    };

    let tip = ui::t!(
        "projects.overview.repo_tip",
        path = repo.path.display().to_string()
    );
    div()
        .id(ElementId::named_usize("overview-row", index))
        .debug_selector(move || format!("overview-row-{index}"))
        .w_full()
        .h(height)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .cursor_pointer()
        .when(!last, |row| row.border_b_1().border_color(colors.border))
        .when(selected, |row| row.bg(colors.selection_inactive))
        .when(!selected, |row| {
            row.hover(move |style| style.bg(colors.hover))
        })
        .tooltip(Tooltip::text(tip))
        .on_click(on_click)
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            repo_menu(menu_path.clone(), event.position, window, cx);
        })
        .child(check)
        .child(name)
        .child(branch)
        .child(changes)
        .child(sync)
        .child(fetch)
        .child(commit)
        .child(state)
}

/// The empty State cell of row `index`.
fn state_base(index: usize) -> Stateful<Div> {
    fixed(div(), STATE_W)
        .id(ElementId::named_usize("overview-state", index))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(FS_SM)
}

/// The State cell of a repository that took part in a bulk run: "Pulling…"
/// with a turning icon while it runs, then what became of it. The text of a
/// skip and of a failure is also the tooltip (the cell may cut it short).
fn run_state(
    state: Stateful<Div>,
    index: usize,
    cell: Option<&CellState>,
    colors: ThemeColors,
) -> Stateful<Div> {
    let text = |text: String| div().min_w_0().truncate().child(text);
    let icon = |name: IconName, color: Hsla| Icon::new(name).size(px(12.)).color(color);
    match cell {
        None => state,
        Some(CellState::Running(kind)) => state
            .child(spinning_icon(
                ElementId::named_usize("overview-spin", index),
                px(12.),
                colors.accent,
            ))
            .child(text(kind.running_label().to_string())),
        Some(CellState::Done(outcome)) => match outcome {
            RepoOutcome::Ok(message) => state
                .child(icon(IconName::Check, colors.success))
                .child(text(message.clone())),
            RepoOutcome::UpToDate(message) => state
                .child(icon(IconName::Check, colors.muted))
                .child(text(message.clone())),
            RepoOutcome::Skipped(message) => state
                .tooltip(Tooltip::text(message.clone()))
                .child(icon(IconName::Info, colors.warning))
                .child(text(message.clone())),
            RepoOutcome::Failed(message) => state
                .tooltip(Tooltip::text(message.clone()))
                .child(icon(IconName::Err, colors.error))
                .child(text(
                    ui::t!("projects.bulk.failed", msg = message.clone()).to_string(),
                )),
        },
    }
}

/// A checkbox column cell. A click on it does not select the row.
fn check_cell(
    id: impl Into<ElementId>,
    label: SharedString,
    checked: bool,
    mixed: bool,
    disabled: bool,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let id = id.into();
    div()
        .id(ElementId::Name(format!("{id}-cell").into()))
        .w(px(CHECK_W))
        .flex_none()
        .flex()
        .items_center()
        .tooltip(Tooltip::text(label))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(
            Checkbox::new(id)
                .checked(checked)
                .mixed(mixed)
                .disabled(disabled)
                .on_toggle(move |_, window, cx| on_toggle(window, cx)),
        )
}

/// The status bar's text while the Overview shows.
pub(crate) fn status_text(count: usize, project: &str) -> SharedString {
    ui::i18n::t_count(
        "projects.overview.status",
        count as u64,
        &[("project", &project)],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read() -> RepoStatus {
        RepoStatus::Ok(RepoInfo {
            branch: Some("main".into()),
            detached: false,
            ahead: 0,
            behind: 0,
            has_upstream: true,
            changes: Vec::new(),
            last_fetch: None,
            last_commit: None,
        })
    }

    #[test]
    fn a_group_lists_fifty_files_and_counts_the_rest() {
        assert_eq!(group_split(0), (0, 0));
        assert_eq!(group_split(3), (3, 0));
        assert_eq!(group_split(50), (50, 0));
        assert_eq!(group_split(51), (50, 1));
        assert_eq!(group_split(200), (50, 150), "50 rows and one more-row");
    }

    #[test]
    fn clean_is_only_said_when_every_repository_was_read() {
        let ok = read();
        assert_eq!(clean_note([Some(&ok), Some(&ok)]), CleanNote::Clean);
        assert_eq!(clean_note([Some(&ok), None]), CleanNote::Pending);
        assert_eq!(
            clean_note([Some(&ok), Some(&RepoStatus::Missing)]),
            CleanNote::Unread(1)
        );
        assert_eq!(
            clean_note([
                Some(&RepoStatus::Missing),
                Some(&RepoStatus::NotARepository)
            ]),
            CleanNote::Unread(2),
            "no repository could be read"
        );
        assert_eq!(
            clean_note([None, Some(&RepoStatus::Missing)]),
            CleanNote::Pending
        );
    }
}
