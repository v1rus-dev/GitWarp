//! The project Overview: one table row per repository (branch, local changes,
//! ahead/behind, last fetch, last commit, state) and, below it, the local
//! changes of every repository grouped by repository.
//!
//! It is a session-level view: the [`ProjectSession`](crate::project_session::ProjectSession)
//! owns the entity and the repository views show it in their centre while it
//! is active. The numbers come from [`ProjectStatus`]; the Fetch / Pull / Push
//! buttons and the select column come with the bulk operations.

use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::UNIX_EPOCH;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, ParentElement, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window,
};

use ui::metrics::{FONT_MONO, FS_LG, FS_MD, FS_SM, FS_XS, R_MD};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{Icon, IconName, ScrollArea, Tooltip};

use crate::format::relative_time;
use crate::history_view::unix_now;
use crate::project_panel::{changes_tip, sync_tip};
use crate::project_status::{ProjectStatus, RepoInfo, RepoStatus};
use crate::worktree_glyphs::{ahead_behind_glyph, changes_glyph};

/// The widths of the fixed columns (the others share what is left).
const CHANGES_W: f32 = 72.;
const SYNC_W: f32 = 64.;
const FETCH_W: f32 = 84.;
const STATE_W: f32 = 200.;
/// The file rows of the changes list are indented under the group header.
const FILE_INDENT: f32 = 36.;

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
}

pub(crate) struct ProjectOverview {
    data: Option<OverviewData>,
    status: Entity<ProjectStatus>,
    /// The clicked row (a plain click selects, a double click opens).
    selected: Option<PathBuf>,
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
        self.data = Some(data);
        cx.notify();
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
            // The Fetch / Pull / Push buttons join here.
            .child(div().flex_1());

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
            table = table.child(repo_row(
                index,
                repo,
                status.status(&repo.path),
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
                for (file_index, entry) in info.changes.iter().enumerate() {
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
            }
            groups = groups.child(group);
        }
        let all_loaded = data
            .repos
            .iter()
            .all(|repo| status.status(&repo.path).is_some());
        let changes_body = if groups_count > 0 {
            groups.into_any_element()
        } else if all_loaded {
            div()
                .id("overview-clean")
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(FS_SM)
                .text_color(colors.muted)
                .child(Icon::new(IconName::Check).size(px(14.)).color(colors.muted))
                .child(ui::t!("projects.overview.clean"))
                .into_any_element()
        } else {
            div().into_any_element()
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

    let state = fixed(div(), STATE_W)
        .id(ElementId::named_usize("overview-state", index))
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(FS_SM);
    let state = match status {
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
        .child(name)
        .child(branch)
        .child(changes)
        .child(sync)
        .child(fetch)
        .child(commit)
        .child(state)
}

/// The status bar's text while the Overview shows.
pub(crate) fn status_text(count: usize, project: &str) -> SharedString {
    ui::i18n::t_count(
        "projects.overview.status",
        count as u64,
        &[("project", &project)],
    )
}
