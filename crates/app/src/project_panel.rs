//! What a project window draws around its repositories: the sidebar's Project
//! panel, the titlebar button "project / repo", the switcher dropdown and the
//! empty state of a repository whose folder is gone.
//!
//! Everything here is plain data plus callbacks ([`ProjectChrome`]); the
//! [`ProjectSession`](crate::project_session::ProjectSession) builds it and
//! pushes it into the repository views, so no view reads the session while it
//! renders.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    canvas, div, px, App, Bounds, ClickEvent, ElementId, Entity, EntityId, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use ui::menu::MenuHeader;
use ui::metrics::{FONT_MONO, FS_BASE, FS_SM, FS_XS, R_MD, R_SM, R_XS};
use ui::theme::ThemeColors;
use ui::{Button, ButtonSize, EmptyState, Icon, IconName, MenuEntry, MenuItem, Progress, Tooltip};

use crate::project_bulk::{spinning_icon, ActiveRun, BulkKind, BulkView};
use crate::project_overview::ProjectOverview;
use crate::project_status::StatusSummary;
use crate::projects::ProjectLayout;
use crate::repo_view::TOOL_H;
use crate::workspace::Workspace;
use crate::worktree_glyphs::{ahead_behind_glyph, changes_glyph};

/// How many repository rows the panel shows before it scrolls.
const PANEL_ROWS: f32 = 6.;
/// The project name in the titlebar button never gets wider than this.
const TITLEBAR_PROJECT_MAX: f32 = 84.;

/// Asks the session to show another repository (always deferred).
pub(crate) type SwitchFn = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;
/// A parameterless callback into the session.
pub(crate) type CallbackFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// Opens a menu under the given bounds (the chip or the overflow button).
pub(crate) type MenuFn = Rc<dyn Fn(Bounds<Pixels>, &mut Window, &mut App)>;

/// Shows (`true`) or leaves (`false`) the project Overview; always deferred.
pub(crate) type OverviewFn = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Starts a bulk run of that kind over these repositories (`None`: all of
/// them); always deferred.
pub(crate) type BulkFn = Rc<dyn Fn(BulkKind, Option<Vec<PathBuf>>, &mut Window, &mut App)>;

/// Opens the context menu of a repository at the pointer.
pub(crate) type RepoMenuFn = Rc<dyn Fn(PathBuf, Point<Pixels>, &mut Window, &mut App)>;

/// What a repository's context menu can do to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RepoCommand {
    /// Fetch, Pull or Push.
    Bulk(BulkKind),
    OpenWindow,
    Reveal,
    CopyPath,
    /// Remove from the project (the folder is not touched).
    Remove,
    /// Point a missing repository at its new folder.
    Locate,
}

/// A command on one repository; always deferred.
pub(crate) type RepoActionFn = Rc<dyn Fn(RepoCommand, PathBuf, &mut Window, &mut App)>;

/// What the project menu and the rescan banner can do; always deferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectAction {
    AddRepo,
    Rescan,
    Rename,
    /// Back to Welcome.
    Close,
    /// Asks, then deletes the project and goes back to Welcome.
    RemoveProject,
    /// The banner's Add: opens the dialog listing the new repositories.
    AddFound,
    /// The banner's Dismiss.
    DismissFound,
}

pub(crate) type ProjectActionFn = Rc<dyn Fn(ProjectAction, &mut Window, &mut App)>;

/// The rescan banner: how many new repositories sit in the project's folder.
#[derive(Clone)]
pub(crate) struct FoundBanner {
    pub count: usize,
    /// The folder, `~`-shortened.
    pub folder: SharedString,
}

/// The height of the tab strip and of its tabs.
const STRIP_H: f32 = 30.;
/// The overflow button and the gap before it: the width the tab row loses
/// when the button appears.
const OVERFLOW_BTN_W: f32 = 24.;
/// A tab's name never gets wider than this.
const TAB_NAME_MAX: f32 = 220.;

/// What the tab strip keeps between frames. Built once by the session and
/// shared by every snapshot, so scrolling and measuring survive re-renders.
#[derive(Clone, Default)]
pub(crate) struct TabsState {
    /// The tab row's scroll position; its children are the visible tabs.
    pub scroll: ScrollHandle,
    /// The tabs are wider than the row (measured while painting).
    pub overflow: Rc<Cell<bool>>,
    pub chip_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub overflow_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The panel header's "…" button.
    pub actions_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

/// One repository of the project, as the panel and the dropdown list it.
#[derive(Clone)]
pub(crate) struct PanelRow {
    pub path: PathBuf,
    pub name: SharedString,
    /// The checked-out branch, when known.
    pub branch: Option<SharedString>,
    /// The folder is gone.
    pub missing: bool,
    /// The tab strip does not show a tab for it.
    pub hidden: bool,
    /// Changes and ahead/behind, once the status reader answered.
    pub summary: Option<StatusSummary>,
    /// A bulk run is working on it now.
    pub running: bool,
    /// "Last pull failed: ..." while the repository's last run failed.
    pub failed: Option<SharedString>,
}

/// The snapshot of the project a repository view draws.
#[derive(Clone)]
pub(crate) struct ProjectChrome {
    pub name: SharedString,
    /// The folder the project was scanned from (the name's tooltip).
    pub folder: Option<PathBuf>,
    pub rows: Vec<PanelRow>,
    /// The repository the window shows.
    pub current: PathBuf,
    /// The panel shows only its header.
    pub collapsed: bool,
    pub switch: SwitchFn,
    pub toggle_collapsed: CallbackFn,
    /// Where the repositories are shown: the sidebar panel or the tab strip.
    pub layout: ProjectLayout,
    pub tabs: TabsState,
    /// Hides a repository's tab.
    pub hide_tab: SwitchFn,
    /// Shows a hidden repository's tab again and opens the repository.
    pub show_tab: SwitchFn,
    /// Opens the strip's project menu (the chip).
    pub project_menu: MenuFn,
    /// Opens the panel header's project menu ("…").
    pub actions_menu: MenuFn,
    pub project_action: ProjectActionFn,
    /// New repositories a rescan found and that were not dismissed.
    pub found: Option<FoundBanner>,
    /// Opens the strip's list of all repositories.
    pub overflow_menu: MenuFn,
    /// The Overview replaces the repository's content in the centre.
    pub overview_active: bool,
    pub overview: Entity<ProjectOverview>,
    pub set_overview: OverviewFn,
    /// The bulk run in progress and the states of the last ones.
    pub bulk: BulkView,
    pub run_bulk: BulkFn,
    pub cancel_bulk: CallbackFn,
    /// Opens the Fetch / Pull / Push menu of a repository.
    pub repo_menu: RepoMenuFn,
    /// A network job of the repository succeeded (or was up to date): clears
    /// its failed glyph.
    pub network_ok: SwitchFn,
}

/// The window title of a project window.
pub(crate) fn project_window_title(project: &str, repo: &str) -> String {
    format!("{project} / {repo} \u{2014} GitWarp")
}

/// The text of the Linux title strip: "project / repo".
pub(crate) fn strip_title(project: &str, repo: &str) -> SharedString {
    format!("{project} / {repo}").into()
}

/// The sidebar's Project panel: a header with the collapse twisty and the
/// project's name, then one row per repository (six rows, then it scrolls).
/// `current_branch` replaces the current row's snapshot, which can be older
/// than the view's own HEAD.
pub(crate) fn panel(
    chrome: &ProjectChrome,
    current_branch: Option<SharedString>,
    row_height: Pixels,
    colors: ThemeColors,
) -> impl IntoElement {
    let toggle = chrome.toggle_collapsed.clone();
    let twisty = div()
        .id("project-twisty")
        .w(px(18.))
        .h(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(R_SM)
        .cursor_pointer()
        .text_color(colors.muted)
        .hover(move |style| style.bg(colors.hover).text_color(colors.text))
        .tooltip(Tooltip::text(if chrome.collapsed {
            ui::t!("projects.panel.expand")
        } else {
            ui::t!("projects.panel.collapse")
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| toggle(window, cx))
        .child(
            Icon::new(if chrome.collapsed {
                IconName::ChevR
            } else {
                IconName::ChevD
            })
            .size(px(12.))
            .color(colors.muted),
        );
    let mut name = div()
        .id("project-name")
        .min_w_0()
        .truncate()
        .text_size(FS_XS)
        .font_weight(FontWeight::BOLD)
        .text_color(colors.muted)
        .child(chrome.name.clone());
    if let Some(folder) = &chrome.folder {
        name = name.tooltip(Tooltip::text(folder.display().to_string()));
    }
    let header = div()
        .w_full()
        .h(px(30.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.))
        .pt(px(4.))
        .pr(px(4.))
        .pl(px(2.))
        .child(twisty)
        .child(name)
        .child(div().flex_1())
        .children(bulk_buttons("project-panel", chrome))
        .child(actions_button(chrome));

    let mut panel = div()
        .id("project-panel")
        .debug_selector(|| "project-panel".to_owned())
        .w_full()
        .flex_none()
        .flex()
        .flex_col()
        .pb(px(6.))
        .border_b_1()
        .border_color(colors.border)
        .child(header);
    if !chrome.collapsed {
        if let Some(found) = &chrome.found {
            panel = panel.child(found_banner(found, chrome.project_action.clone(), colors));
        }
        let rows = chrome.rows.iter().enumerate().map(|(index, row)| {
            let branch = if row.path == chrome.current {
                current_branch.clone().or_else(|| row.branch.clone())
            } else {
                row.branch.clone()
            };
            let current = row.path == chrome.current;
            repo_row(
                index,
                row,
                branch,
                current,
                current && !chrome.overview_active,
                chrome.switch.clone(),
                chrome.repo_menu.clone(),
                row_height,
                colors,
            )
        });
        panel = panel.child(
            div()
                .id("project-list")
                .w_full()
                .max_h(row_height * PANEL_ROWS)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        );
    }
    panel
}

/// The panel header's "…" button, which opens the project menu under itself.
fn actions_button(chrome: &ProjectChrome) -> impl IntoElement {
    let menu = chrome.actions_menu.clone();
    let bounds = chrome.tabs.actions_bounds.clone();
    let read = bounds.clone();
    div()
        .debug_selector(|| "project-panel-actions".to_owned())
        .relative()
        .flex_none()
        .child(
            Button::ghost("project-panel-actions")
                .size(ButtonSize::Xs)
                .label("…")
                .tooltip(ui::t!("projects.panel.actions_tip"))
                .on_click(move |_, window, cx| {
                    if let Some(anchor) = read.get() {
                        menu(anchor, window, cx);
                    }
                }),
        )
        .child(
            canvas(
                |bounds, _, _| bounds,
                move |_, painted, _, _| bounds.set(Some(painted)),
            )
            .absolute()
            .inset_0(),
        )
}

/// The rescan banner under the panel header (and at the top of the Overview in
/// the tab layout): Info icon, "N new repositories in folder", Add and Dismiss.
pub(crate) fn found_banner(
    found: &FoundBanner,
    act: ProjectActionFn,
    colors: ThemeColors,
) -> impl IntoElement {
    let (add, dismiss) = (act.clone(), act);
    div()
        .id("project-found")
        .debug_selector(|| "project-found".to_owned())
        .mx(px(8.))
        .mt(px(2.))
        .mb(px(6.))
        .px(px(8.))
        .py(px(6.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(6.))
        .border_1()
        .border_color(colors.accent.opacity(0.45))
        .rounded(R_MD)
        .bg(colors.accent_soft)
        .text_size(FS_SM)
        .text_color(colors.text)
        .child(
            div()
                .flex()
                .items_start()
                .gap(px(6.))
                .child(
                    div()
                        .mt(px(1.))
                        .child(Icon::new(IconName::Info).size(px(14.)).color(colors.accent)),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .gap(px(4.))
                        .child(div().flex_none().font_weight(FontWeight::BOLD).child(
                            ui::i18n::t_count("projects.found.banner", found.count as u64, &[]),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(ui::t!("projects.found.in", folder = found.folder.clone())),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    Button::primary("project-found-add")
                        .size(ButtonSize::Small)
                        .label(ui::t!("projects.found.add"))
                        .on_click(move |_, window, cx| add(ProjectAction::AddFound, window, cx)),
                )
                .child(
                    Button::new("project-found-dismiss")
                        .size(ButtonSize::Small)
                        .label(ui::t!("projects.found.dismiss"))
                        .on_click(move |_, window, cx| {
                            dismiss(ProjectAction::DismissFound, window, cx)
                        }),
                ),
        )
}

/// The icon buttons Fetch all and Pull all of the panel's header and the tab
/// strip. They are disabled while a run goes, with the reason as tooltip.
fn bulk_buttons(prefix: &'static str, chrome: &ProjectChrome) -> [impl IntoElement; 2] {
    let busy = chrome.bulk.busy();
    [BulkKind::Fetch, BulkKind::Pull].map(|kind| {
        let run = chrome.run_bulk.clone();
        let (id, tip) = match kind {
            BulkKind::Fetch => (
                format!("{prefix}-fetch-all"),
                ui::t!("projects.bulk.tip.fetch_all"),
            ),
            _ => (
                format!("{prefix}-pull-all"),
                ui::t!("projects.bulk.tip.pull_all"),
            ),
        };
        let selector = id.clone();
        div()
            .debug_selector(move || selector.clone())
            .flex_none()
            .child(
                Button::ghost(SharedString::from(id))
                    .size(ButtonSize::Xs)
                    .icon_only(kind.icon())
                    .tooltip(if busy {
                        ui::t!("projects.bulk.skip.busy")
                    } else {
                        tip
                    })
                    .disabled(busy)
                    .on_click(move |_, window, cx| run(kind, None, window, cx)),
            )
    })
}

/// The status bar's part of a run: the spinner, "Pulling 2 of 6…", the
/// progress bar and the Cancel link.
pub(crate) fn bulk_progress(
    run: ActiveRun,
    cancel: CallbackFn,
    colors: ThemeColors,
) -> impl IntoElement {
    div()
        .id("bulk-status")
        .debug_selector(|| "bulk-status".to_owned())
        .flex()
        .items_center()
        .gap(px(8.))
        .child(spinning_icon("bulk-status-spinner", px(12.), colors.text))
        .child(run.progress_text())
        .child(Progress::new("bulk-status-progress", run.fraction()))
        .child(
            div()
                .id("bulk-cancel")
                .debug_selector(|| "bulk-cancel".to_owned())
                .cursor_pointer()
                .text_color(colors.accent)
                .hover(move |style| style.text_color(colors.accent_hover).underline())
                .on_click(move |_, window, cx| cancel(window, cx))
                .child(ui::t!("projects.bulk.cancel")),
        )
}

/// The context menu of a repository. A folder that exists gets Open in new
/// window, Fetch / Pull / Push (`busy` disables them while a run goes),
/// Reveal, Copy path and Remove from project; a missing one only Locate… and
/// Remove from project.
pub(crate) fn repo_menu_entries(
    path: &std::path::Path,
    missing: bool,
    busy: bool,
    run: RepoActionFn,
) -> Vec<MenuEntry> {
    let item = |label: SharedString, icon: IconName, command: RepoCommand| {
        let run = run.clone();
        let path = path.to_path_buf();
        MenuItem::new(label)
            .icon(icon)
            .action(move |window, cx| run(command, path.clone(), window, cx))
    };
    let remove = MenuEntry::Item(
        item(
            ui::t!("projects.missing.remove"),
            IconName::Trash,
            RepoCommand::Remove,
        )
        .danger(),
    );
    if missing {
        return vec![
            MenuEntry::Item(item(
                ui::t!("welcome.recent.menu.locate"),
                IconName::Folder,
                RepoCommand::Locate,
            )),
            MenuEntry::Separator,
            remove,
        ];
    }
    let mut entries = vec![
        MenuEntry::Item(item(
            ui::t!("welcome.recent.menu.open_window"),
            IconName::External,
            RepoCommand::OpenWindow,
        )),
        MenuEntry::Separator,
    ];
    for kind in [BulkKind::Fetch, BulkKind::Pull, BulkKind::Push] {
        let mut bulk = item(kind.noun(), kind.icon(), RepoCommand::Bulk(kind)).disabled(busy);
        if busy {
            bulk = bulk.hint(ui::t!("projects.bulk.skip.busy"));
        }
        entries.push(MenuEntry::Item(bulk));
    }
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(item(
        ui::t!("welcome.recent.menu.reveal"),
        IconName::Folder,
        RepoCommand::Reveal,
    )));
    entries.push(MenuEntry::Item(item(
        ui::t!("welcome.recent.menu.copy_path"),
        IconName::Copy,
        RepoCommand::CopyPath,
    )));
    entries.push(MenuEntry::Separator);
    entries.push(remove);
    entries
}

/// One repository row: icon, name, the branch in mono and the status glyphs.
/// `current` is the repository the window is on (it keeps the accent bar);
/// `selected` also paints the selection, which the Overview takes away.
#[allow(clippy::too_many_arguments)]
fn repo_row(
    index: usize,
    row: &PanelRow,
    branch: Option<SharedString>,
    current: bool,
    selected: bool,
    switch: SwitchFn,
    repo_menu: RepoMenuFn,
    row_height: Pixels,
    colors: ThemeColors,
) -> impl IntoElement {
    let path = row.path.clone();
    let key_path = row.path.clone();
    let menu_path = row.path.clone();
    let key_switch = switch.clone();
    let tooltip = if row.missing {
        format!(
            "{}\n{}",
            row.path.display(),
            ui::t!("projects.panel.missing_tip")
        )
    } else {
        row.path.display().to_string()
    };
    let foreground = if selected {
        colors.selection_fg
    } else if row.missing {
        colors.muted
    } else {
        colors.text
    };
    let icon_color = if row.missing {
        colors.warning
    } else if selected {
        colors.selection_fg
    } else {
        colors.muted
    };
    div()
        .id(ElementId::NamedInteger("project-row".into(), index as u64))
        .debug_selector(move || format!("project-row-{index}"))
        .relative()
        .w_full()
        .h(row_height)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .mx(px(6.))
        .pl(px(8.))
        .pr(px(8.))
        .rounded(R_SM)
        .cursor_pointer()
        .text_size(FS_BASE)
        .text_color(foreground)
        .tooltip(Tooltip::text(tooltip))
        .focusable()
        .when(selected, |row| row.bg(colors.selection))
        .when(current, |row| {
            row.child(
                div()
                    .absolute()
                    .left(px(-4.))
                    .top(px(4.))
                    .bottom(px(4.))
                    .w(px(2.))
                    .rounded(px(1.))
                    .bg(colors.accent),
            )
        })
        .when(!selected, |row| {
            row.hover(move |style| style.bg(colors.hover))
        })
        .on_click(move |_, window, cx| switch(path.clone(), window, cx))
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            repo_menu(menu_path.clone(), event.position, window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                key_switch(key_path.clone(), window, cx);
            }
        })
        .child(
            Icon::new(if row.missing {
                IconName::Warn
            } else {
                IconName::Repo
            })
            .size(px(14.))
            .color(icon_color),
        )
        .child(
            div()
                .flex_initial()
                .min_w_0()
                .truncate()
                .child(row.name.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(FONT_MONO)
                .text_size(FS_SM)
                .text_color(if selected {
                    colors.selection_sub
                } else {
                    colors.muted
                })
                .when_some(branch.filter(|_| !row.missing), |this, branch| {
                    this.child(branch)
                }),
        )
        .child(
            status_glyphs(
                "project-row-tail",
                index,
                row,
                selected.then_some(colors.selection_fg),
                false,
                colors,
            )
            .ml_auto(),
        )
}

/// The tooltip of the changes glyph.
pub(crate) fn changes_tip(count: usize) -> SharedString {
    ui::i18n::t_count("worktrees.glyph.changed", count as u64, &[])
}

/// The tooltip of the ahead/behind glyph: "2 to push, 4 to pull".
pub(crate) fn sync_tip(ahead: usize, behind: usize) -> String {
    let mut parts = Vec::new();
    if ahead > 0 {
        parts.push(ui::t!("projects.glyph.to_push", n = ahead).to_string());
    }
    if behind > 0 {
        parts.push(ui::t!("projects.glyph.to_pull", n = behind).to_string());
    }
    parts.join(", ")
}

/// The status glyphs of a panel row or a tab: the warning for a missing
/// folder, else changes (an edit icon, or a dot in a tab) and ahead/behind.
/// Every glyph is an icon or a number with a tooltip in words. `recolor` puts
/// them on the selection's foreground.
fn status_glyphs(
    prefix: &'static str,
    index: usize,
    row: &PanelRow,
    recolor: Option<gpui::Hsla>,
    dot: bool,
    colors: ThemeColors,
) -> gpui::Stateful<gpui::Div> {
    let glyph_id = |part: &'static str| {
        ElementId::NamedInteger(format!("{prefix}-{part}").into(), index as u64)
    };
    let tail = div()
        .id(ElementId::NamedInteger(prefix.into(), index as u64))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .when(row.running, |tail| {
            tail.child(
                div()
                    .id(glyph_id("running"))
                    .debug_selector(move || format!("{prefix}-running-{index}"))
                    .flex()
                    .items_center()
                    .tooltip(Tooltip::text(ui::t!("projects.bulk.running")))
                    .child(spinning_icon(
                        glyph_id("spin"),
                        px(12.),
                        recolor.unwrap_or(colors.accent),
                    )),
            )
        });
    let tail = tail.when_some(row.failed.clone(), |tail, tip| {
        tail.child(
            div()
                .id(glyph_id("failed"))
                .debug_selector(move || format!("{prefix}-failed-{index}"))
                .flex()
                .items_center()
                .child(Icon::new(IconName::Err).size(px(12.)).color(colors.error))
                .tooltip(Tooltip::text(tip)),
        )
    });
    if row.missing {
        return tail.child(
            div()
                .id(glyph_id("gone"))
                .flex()
                .items_center()
                .child(
                    Icon::new(IconName::Warn)
                        .size(px(12.))
                        .color(recolor.unwrap_or(colors.warning)),
                )
                .tooltip(Tooltip::text(ui::t!("projects.panel.missing_tip"))),
        );
    }
    let Some(summary) = row.summary else {
        return tail;
    };
    tail.when(summary.changes > 0, |tail| {
        tail.child(
            changes_glyph(
                glyph_id("changes"),
                summary.changes,
                dot,
                recolor.unwrap_or(colors.warning),
                changes_tip(summary.changes),
            )
            .debug_selector(move || format!("{prefix}-changes-{index}")),
        )
    })
    .when(summary.ahead > 0 || summary.behind > 0, |tail| {
        tail.child(
            ahead_behind_glyph(
                glyph_id("sync"),
                summary.ahead,
                summary.behind,
                recolor.unwrap_or(colors.muted),
                sync_tip(summary.ahead, summary.behind),
            )
            .debug_selector(move || format!("{prefix}-sync-{index}")),
        )
    })
}

/// The tab strip under the titlebar: the project chip, then one tab per
/// repository that is not hidden (the row scrolls sideways when they do not
/// fit), the overflow list when needed, and the shortcut hint.
///
/// `owner` is the view that draws the strip: it is asked to redraw when the
/// measured overflow changes.
pub(crate) fn tabs_strip(
    chrome: &ProjectChrome,
    owner: EntityId,
    colors: ThemeColors,
) -> impl IntoElement {
    let state = chrome.tabs.clone();
    let any_hidden = chrome.rows.iter().any(|row| row.hidden);
    let show_overflow = state.overflow.get() || any_hidden;

    let chip = {
        let menu = chrome.project_menu.clone();
        let bounds = state.chip_bounds.clone();
        let read = state.chip_bounds.clone();
        div()
            .id("project-chip")
            .debug_selector(|| "project-chip".to_owned())
            .relative()
            .h(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(6.))
            .border_1()
            .border_color(colors.border_strong)
            .rounded(R_SM)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.text)
            .cursor_pointer()
            .hover(move |style| style.bg(colors.hover))
            .tooltip(Tooltip::text(ui::t!("projects.tabs.menu_tip")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                if let Some(anchor) = read.get() {
                    menu(anchor, window, cx);
                }
            })
            .child(Icon::new(IconName::Box).size(px(14.)).color(colors.muted))
            .child(div().max_w(px(180.)).truncate().child(chrome.name.clone()))
            .child(Icon::new(IconName::ChevD).size(px(12.)).color(colors.muted))
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, painted, _, _| bounds.set(Some(painted)),
                )
                .absolute()
                .inset_0(),
            )
    };
    let separator = div()
        .w(px(1.))
        .h(px(16.))
        .flex_none()
        .mx(px(2.))
        .bg(colors.border);

    let visible: Vec<&PanelRow> = chrome.rows.iter().filter(|row| !row.hidden).collect();
    let tabs = visible
        .iter()
        .enumerate()
        .map(|(index, row)| tab(index, row, row.path == chrome.current, chrome, colors));
    let row = div()
        .id("project-tab-row")
        .min_w_0()
        .h_full()
        .flex()
        .items_stretch()
        .overflow_x_scroll()
        .track_scroll(&state.scroll)
        .children(tabs);

    let overflow = show_overflow.then(|| {
        let menu = chrome.overflow_menu.clone();
        let bounds = state.overflow_bounds.clone();
        let read = state.overflow_bounds.clone();
        div()
            .id("project-tabs-overflow")
            .debug_selector(|| "project-tabs-overflow".to_owned())
            .relative()
            .w(px(22.))
            .h(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(R_SM)
            .cursor_pointer()
            .hover(move |style| style.bg(colors.hover))
            .tooltip(Tooltip::text(ui::t!("projects.tabs.overflow_tip")))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                if let Some(anchor) = read.get() {
                    menu(anchor, window, cx);
                }
            })
            .child(Icon::new(IconName::ChevD).size(px(12.)).color(colors.muted))
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |_, painted, _, _| bounds.set(Some(painted)),
                )
                .absolute()
                .inset_0(),
            )
    });

    let add_tab = {
        let act = chrome.project_action.clone();
        div()
            .debug_selector(|| "project-tabs-add".to_owned())
            .flex_none()
            .child(
                Button::ghost("project-tabs-add")
                    .size(ButtonSize::Xs)
                    .icon_only(IconName::Plus)
                    .tooltip(ui::t!("projects.tabs.add_tip"))
                    .on_click(move |_, window, cx| act(ProjectAction::AddRepo, window, cx)),
            )
    };

    let hint = div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .overflow_hidden()
        .text_size(FS_XS)
        .text_color(colors.muted)
        .child(
            div()
                .flex_none()
                .h(px(16.))
                .px(px(5.))
                .flex()
                .items_center()
                .border_1()
                .border_color(colors.border_strong)
                .rounded(R_XS)
                .font_family(FONT_MONO)
                .child(ui::t!("projects.tabs.hint_keys")),
        )
        .child(div().truncate().child(ui::t!("projects.tabs.hint")));

    // The overflow is measured as painted: the width of all tabs against the
    // row, counting the button's own width when it is shown (otherwise the
    // button would appear and disappear by turns near the limit).
    let last_index = visible.len().saturating_sub(1);
    let measure = {
        let scroll = state.scroll.clone();
        let flag = state.overflow.clone();
        canvas(
            |_, _, _| (),
            move |_, _, _, cx| {
                let (Some(first), Some(last)) = (
                    scroll.bounds_for_item(0),
                    scroll.bounds_for_item(last_index),
                ) else {
                    return;
                };
                let content = last.right() - first.left();
                let viewport = scroll.bounds().size.width;
                let shown = flag.get() || any_hidden;
                let button = if shown { px(OVERFLOW_BTN_W) } else { px(0.) };
                let over = content > viewport + button;
                if flag.replace(over) != over {
                    cx.notify(owner);
                }
            },
        )
        .absolute()
        .inset_0()
    };

    div()
        .id("project-tabs")
        .debug_selector(|| "project-tabs".to_owned())
        .relative()
        .w_full()
        .h(px(STRIP_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .px(px(6.))
        .bg(colors.surface)
        .border_b_1()
        .border_color(colors.border)
        .text_size(FS_BASE)
        .child(chip)
        .children(bulk_buttons("project-tabs", chrome))
        .child(separator)
        .child(row)
        .children(overflow)
        .child(add_tab)
        .child(div().flex_1())
        .child(hint)
        .child(measure)
}

/// One tab: icon, name, the (empty) tail the status glyphs will fill, and the
/// hide button. Middle-click hides it too.
fn tab(
    index: usize,
    row: &PanelRow,
    active: bool,
    chrome: &ProjectChrome,
    colors: ThemeColors,
) -> impl IntoElement {
    let group = SharedString::from(format!("project-tab-{index}"));
    let tooltip = if row.missing {
        format!(
            "{}\n{}",
            row.path.display(),
            ui::t!("projects.panel.missing_tip")
        )
    } else {
        row.path.display().to_string()
    };
    let icon_color = if row.missing {
        colors.warning
    } else if active {
        colors.accent
    } else {
        colors.muted
    };
    let switch = chrome.switch.clone();
    let repo_menu = chrome.repo_menu.clone();
    let menu_path = row.path.clone();
    let hide_middle = chrome.hide_tab.clone();
    let hide_button = chrome.hide_tab.clone();
    let (switch_path, middle_path, button_path) =
        (row.path.clone(), row.path.clone(), row.path.clone());

    let close = div()
        .id(ElementId::NamedInteger(
            "project-tab-close".into(),
            index as u64,
        ))
        .debug_selector(move || format!("project-tab-close-{index}"))
        .w(px(16.))
        .h(px(16.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(R_XS)
        .cursor_pointer()
        .text_color(colors.muted)
        .when(!active, |close| {
            close
                .invisible()
                .group_hover(group.clone(), |style| style.visible())
        })
        .hover(move |style| style.bg(colors.active).text_color(colors.text))
        .tooltip(Tooltip::text(ui::t!("projects.tabs.hide_tip")))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            hide_button(button_path.clone(), window, cx);
        })
        .child(Icon::new(IconName::X).size(px(10.)).color(colors.muted));

    div()
        .id(ElementId::NamedInteger("project-tab".into(), index as u64))
        .debug_selector(move || format!("project-tab-{index}"))
        .group(group)
        .relative()
        .h(px(STRIP_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .pl(px(10.))
        .pr(px(6.))
        .border_r_1()
        .when(index == 0, |tab| tab.border_l_1())
        .border_color(colors.border)
        .cursor_pointer()
        .text_color(if active { colors.text } else { colors.muted })
        .when(active, |tab| {
            tab.bg(colors.bg).font_weight(FontWeight::BOLD).child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .bg(colors.accent),
            )
        })
        .when(!active, |tab| {
            tab.hover(move |style| style.bg(colors.hover).text_color(colors.text))
        })
        .tooltip(Tooltip::text(tooltip))
        .on_click(move |_, window, cx| switch(switch_path.clone(), window, cx))
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            repo_menu(menu_path.clone(), event.position, window, cx);
        })
        .on_aux_click(move |event, window, cx| {
            if event.is_middle_click() {
                hide_middle(middle_path.clone(), window, cx);
            }
        })
        .child(
            Icon::new(if row.missing {
                IconName::Warn
            } else {
                IconName::Repo
            })
            .size(px(12.))
            .color(icon_color),
        )
        .child(
            div()
                .max_w(px(TAB_NAME_MAX))
                .truncate()
                .child(row.name.clone()),
        )
        .child(status_glyphs(
            "project-tab-tail",
            index,
            row,
            None,
            true,
            colors,
        ))
        .child(close)
}

/// The project menu. With `top` (the tab strip's chip) it starts with Fetch all
/// and Pull all; both menus go on with Push all, Add repository…, Rescan folder
/// (only for a project with a folder), Rename project…, Open overview,
/// Switch Project…, then Close project and Remove project….
pub(crate) fn project_entries(chrome: &ProjectChrome, top: bool, cx: &gpui::App) -> Vec<MenuEntry> {
    let busy = chrome.bulk.busy();
    let mut entries = Vec::new();
    let kinds: &[BulkKind] = if top {
        &[BulkKind::Fetch, BulkKind::Pull, BulkKind::Push]
    } else {
        &[BulkKind::Push]
    };
    for &kind in kinds {
        let run = chrome.run_bulk.clone();
        let mut item = MenuItem::new(kind.button_label(None))
            .icon(kind.icon())
            .disabled(busy)
            .action(move |window, cx| run(kind, None, window, cx));
        if busy {
            item = item.hint(ui::t!("projects.bulk.skip.busy"));
        }
        entries.push(MenuEntry::Item(item));
    }
    let act = |label: SharedString, icon: IconName, action: ProjectAction| {
        let run = chrome.project_action.clone();
        MenuItem::new(label)
            .icon(icon)
            .action(move |window, cx| run(action, window, cx))
    };
    entries.push(MenuEntry::Item(act(
        ui::t!("projects.menu.add_repo"),
        IconName::Plus,
        ProjectAction::AddRepo,
    )));
    if chrome.folder.is_some() {
        entries.push(MenuEntry::Item(act(
            ui::t!("projects.menu.rescan"),
            IconName::Sync,
            ProjectAction::Rescan,
        )));
    }
    entries.push(MenuEntry::Item(act(
        ui::t!("projects.menu.rename_project"),
        IconName::Edit,
        ProjectAction::Rename,
    )));
    let set_overview = chrome.set_overview.clone();
    entries.push(MenuEntry::Item(
        MenuItem::new(ui::t!("projects.menu.open_overview"))
            .icon(IconName::Tasklist)
            .action(move |window, cx| set_overview(true, window, cx)),
    ));
    let mut switch = MenuItem::new(ui::t!("app.menu.switch_project"))
        .icon(IconName::Box)
        // The picker belongs to the window: ask it by action, once the menu
        // has closed and the focus is back in the workspace.
        .action(|window, cx| {
            window.defer(cx, |window, cx| {
                window.dispatch_action(Box::new(crate::workspace::SwitchProject), cx)
            })
        });
    if let Some(cap) = crate::settings_ui::keybindings::key_cap(cx, "switch_project") {
        switch = switch.shortcut(cap);
    }
    entries.push(MenuEntry::Item(switch));
    entries.push(MenuEntry::Separator);
    entries.push(MenuEntry::Item(
        act(
            ui::t!("projects.menu.close_project"),
            IconName::X,
            ProjectAction::Close,
        )
        .shortcut(ui::kbd::platform_label("Ctrl+Shift+W")),
    ));
    entries.push(MenuEntry::Item(
        act(
            ui::t!("projects.menu.remove_project"),
            IconName::Trash,
            ProjectAction::RemoveProject,
        )
        .danger(),
    ));
    entries
}

/// The overflow button's menu: every repository of the project; a hidden one
/// says so and is shown again (and opened) when picked.
pub(crate) fn overflow_entries(
    chrome: &ProjectChrome,
    current_branch: Option<SharedString>,
) -> Vec<MenuEntry> {
    repo_entries(chrome, current_branch, true)
}

/// The dropdown hint of a repository: "branch · 3 changed · ↑2 · ↓1", or
/// "folder missing".
fn row_hint(row: &PanelRow, branch: Option<SharedString>) -> Option<SharedString> {
    let mut parts: Vec<String> = Vec::new();
    if row.missing {
        parts.push(ui::t!("projects.hint.missing").to_string());
    } else {
        parts.extend(branch.map(|branch| branch.to_string()));
        if let Some(summary) = row.summary {
            if summary.changes > 0 {
                parts.push(ui::t!("projects.hint.changed", n = summary.changes).to_string());
            }
            if summary.ahead > 0 {
                parts.push(format!("↑{}", summary.ahead));
            }
            if summary.behind > 0 {
                parts.push(format!("↓{}", summary.behind));
            }
        }
    }
    if let Some(tip) = &row.failed {
        parts.push(tip.to_string());
    }
    (!parts.is_empty()).then(|| parts.join(" · ").into())
}

/// One menu item per repository. With `mark_hidden`, a hidden repository gets
/// the Eye icon and "hidden · show in tabs" instead of its branch.
fn repo_entries(
    chrome: &ProjectChrome,
    current_branch: Option<SharedString>,
    mark_hidden: bool,
) -> Vec<MenuEntry> {
    chrome
        .rows
        .iter()
        .map(|row| {
            let current = row.path == chrome.current;
            let branch = if current {
                current_branch.clone().or_else(|| row.branch.clone())
            } else {
                row.branch.clone()
            };
            let switch = if mark_hidden && row.hidden {
                chrome.show_tab.clone()
            } else {
                chrome.switch.clone()
            };
            let path = row.path.clone();
            let mut item = MenuItem::new(row.name.clone())
                .icon(if current {
                    IconName::Check
                } else if mark_hidden && row.hidden {
                    IconName::Eye
                } else if row.missing {
                    IconName::Warn
                } else {
                    IconName::Repo
                })
                .action(move |window, cx| switch(path.clone(), window, cx));
            if mark_hidden && row.hidden {
                item = item.hint(ui::t!("projects.tabs.hidden_hint"));
            } else if let Some(hint) = row_hint(row, branch) {
                item = item.hint(hint);
            }
            MenuEntry::Item(item)
        })
        .collect()
}

/// The titlebar's repository button of a project window: Box icon, the
/// project's name (muted, never over 84 px), a slash, the repository's name in
/// bold and the chevron. `repo_name` is `None` on a narrow bar.
#[allow(clippy::too_many_arguments)]
pub(crate) fn titlebar_button(
    project: SharedString,
    repo: SharedString,
    repo_name_max: Option<f32>,
    padding: f32,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
    colors: ThemeColors,
) -> impl IntoElement {
    let kbd = crate::settings_ui::keybindings::key_cap(cx, "repo_switcher");
    let label = ui::t!("projects.switcher.tip");
    let mut row = div()
        .id("repo-switcher")
        .relative()
        .h(px(TOOL_H))
        .px(px(padding))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded(R_SM)
        .cursor_pointer()
        .hover(move |style| style.bg(colors.hover))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .child(Icon::new(IconName::Box).size(px(14.)).color(colors.muted));
    row = match kbd {
        Some(kbd) => row.tooltip(Tooltip::with_kbd(label, kbd)),
        None => row.tooltip(Tooltip::text(label)),
    };
    if let Some(max) = repo_name_max {
        row = row
            .child(
                div()
                    .max_w(px(TITLEBAR_PROJECT_MAX))
                    .truncate()
                    .font_weight(FontWeight::NORMAL)
                    .text_color(colors.muted)
                    .child(project),
            )
            .child(div().text_color(colors.muted).child("/"))
            .child(
                div()
                    .max_w(px(max))
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .child(repo),
            );
    }
    row.child(Icon::new(IconName::ChevD).size(px(12.)).color(colors.muted))
        .child(
            canvas(
                |bounds, _, _| bounds,
                move |_, painted, _, _| bounds.set(Some(painted)),
            )
            .absolute()
            .inset_0(),
        )
}

/// The Overview row above the panel (a repository view's nav list and the
/// missing-folder state have it): the row only, each caller pads it.
pub(crate) fn overview_nav_row(chrome: &ProjectChrome, colors: ThemeColors) -> impl IntoElement {
    let active = chrome.overview_active;
    let set_overview = chrome.set_overview.clone();
    crate::repo_view::view_nav_row(
        "view-nav-overview",
        IconName::Tasklist,
        ui::t!("projects.overview.row"),
        active,
        Some(Tooltip::new(ui::t!("projects.overview.row_tip"))),
        None,
        colors,
        move |_, window, cx| set_overview(!active, window, cx),
    )
}

/// The status bar's git item: the version label, the tooltip with the source,
/// and a click that opens Settings at Git.
pub(crate) fn git_status_item(
    label: SharedString,
    tooltip: SharedString,
    workspace: WeakEntity<Workspace>,
    colors: ThemeColors,
) -> impl IntoElement {
    div()
        .id("status-git")
        .h(px(20.))
        .px(px(6.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(R_SM)
        .text_color(colors.muted)
        .cursor_pointer()
        .hover(move |this| this.bg(colors.hover))
        .tooltip(Tooltip::text(tooltip))
        .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.open_settings_at(crate::settings_ui::Page::Git, window, cx)
            });
        })
        .child(Icon::new(IconName::Git).size(px(12.)).color(colors.muted))
        .child(label)
}

/// The single repositories of Recent as the dropdown lists them: path and the
/// folder's name.
pub(crate) fn recent_repos(cx: &App) -> Vec<(PathBuf, SharedString)> {
    cx.try_global::<crate::AppSettings>()
        .map(|state| {
            state
                .settings
                .recent
                .iter()
                .map(|repo| (repo.path.clone(), crate::workspace::repo_name(&repo.path)))
                .collect()
        })
        .unwrap_or_default()
}

/// The dropdown under the titlebar button: the project's repositories (check
/// on the current one, warning on a missing folder, branch as the hint), then
/// the single repositories of Recent, then Open repository… and Open project….
/// Recent entries and Open repository… leave the project.
pub(crate) fn switcher_entries(
    chrome: &ProjectChrome,
    current_branch: Option<SharedString>,
    recent: &[(PathBuf, SharedString)],
    workspace: &WeakEntity<Workspace>,
) -> Vec<MenuEntry> {
    let mut entries = vec![MenuEntry::Header(MenuHeader::new(chrome.name.clone()))];
    for row in &chrome.rows {
        let current = row.path == chrome.current;
        let branch = if current {
            current_branch.clone().or_else(|| row.branch.clone())
        } else {
            row.branch.clone()
        };
        let switch = chrome.switch.clone();
        let path = row.path.clone();
        let mut item = MenuItem::new(row.name.clone())
            .icon(if current {
                IconName::Check
            } else if row.missing {
                IconName::Warn
            } else {
                IconName::Repo
            })
            .action(move |window, cx| switch(path.clone(), window, cx));
        if let Some(hint) = row_hint(row, branch) {
            item = item.hint(hint);
        }
        entries.push(MenuEntry::Item(item));
    }
    // A repository of the project is listed above already.
    let recent: Vec<&(PathBuf, SharedString)> = recent
        .iter()
        .filter(|(path, _)| !chrome.rows.iter().any(|row| row.path == *path))
        .collect();
    if !recent.is_empty() {
        entries.push(MenuEntry::Header(MenuHeader::new(ui::t!(
            "projects.menu.recent"
        ))));
        for (path, name) in recent {
            let workspace = workspace.clone();
            let path = path.clone();
            entries.push(MenuEntry::Item(
                MenuItem::new(name.clone())
                    .icon(IconName::Folder)
                    .action(move |window, cx| {
                        workspace
                            .update(cx, |workspace, cx| {
                                workspace.leave_project_and_open(path.clone(), window, cx);
                            })
                            .ok();
                    }),
            ));
        }
    }
    entries.push(MenuEntry::Separator);
    let open_workspace = workspace.clone();
    entries.push(MenuEntry::Item(
        MenuItem::new(ui::t!("repo.menu.open_repository"))
            .icon(IconName::Folder)
            .shortcut("Ctrl+O")
            .action(move |window, cx| {
                open_workspace
                    .update(cx, |workspace, cx| {
                        workspace.open_repository_dialog(window, cx)
                    })
                    .ok();
            }),
    ));
    let project_workspace = workspace.clone();
    entries.push(MenuEntry::Item(
        MenuItem::new(ui::t!("projects.menu.open_project"))
            .icon(IconName::Box)
            .action(move |window, cx| {
                project_workspace
                    .update(cx, |workspace, cx| {
                        workspace.open_project_folder(window, cx)
                    })
                    .ok();
            }),
    ));
    entries
}

/// The centre of a project window whose repository folder is gone: Locate…
/// and Remove from project.
pub(crate) fn missing_state(
    name: SharedString,
    path: &std::path::Path,
    on_locate: CallbackFn,
    on_remove: CallbackFn,
    colors: ThemeColors,
) -> impl IntoElement {
    EmptyState::new(ui::t!("projects.missing.title", name = name))
        .icon(IconName::Warn)
        .icon_color(colors.warning)
        .body(
            div()
                .font_family(FONT_MONO)
                .text_size(FS_SM)
                .text_color(colors.muted)
                .child(path.display().to_string()),
        )
        .actions(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(
                    div()
                        .debug_selector(|| "project-locate-missing".to_owned())
                        .child(
                            Button::new("project-locate-missing")
                                .icon(IconName::Folder)
                                .label(ui::t!("welcome.recent.menu.locate"))
                                .on_click(move |_, window, cx| on_locate(window, cx)),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "project-remove-missing".to_owned())
                        .child(
                            Button::new("project-remove-missing")
                                .label(ui::t!("projects.missing.remove"))
                                .on_click(move |_, window, cx| on_remove(window, cx)),
                        ),
                ),
        )
}
