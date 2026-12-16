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
    canvas, div, px, App, Bounds, ClickEvent, ElementId, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Pixels, SharedString, StatefulInteractiveElement,
    Styled, WeakEntity, Window,
};

use ui::menu::MenuHeader;
use ui::metrics::{FONT_MONO, FS_BASE, FS_SM, FS_XS, R_SM};
use ui::theme::ThemeColors;
use ui::{Button, EmptyState, Icon, IconName, MenuEntry, MenuItem, Tooltip};

use crate::repo_view::TOOL_H;
use crate::workspace::Workspace;

/// How many repository rows the panel shows before it scrolls.
const PANEL_ROWS: f32 = 6.;
/// The project name in the titlebar button never gets wider than this.
const TITLEBAR_PROJECT_MAX: f32 = 84.;

/// Asks the session to show another repository (always deferred).
pub(crate) type SwitchFn = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;
/// A parameterless callback into the session.
pub(crate) type CallbackFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// One repository of the project, as the panel and the dropdown list it.
#[derive(Clone)]
pub(crate) struct PanelRow {
    pub path: PathBuf,
    pub name: SharedString,
    /// The checked-out branch, when known.
    pub branch: Option<SharedString>,
    /// The folder is gone.
    pub missing: bool,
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
        .child(name);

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
        let rows = chrome.rows.iter().enumerate().map(|(index, row)| {
            let branch = if row.path == chrome.current {
                current_branch.clone().or_else(|| row.branch.clone())
            } else {
                row.branch.clone()
            };
            repo_row(
                index,
                row,
                branch,
                row.path == chrome.current,
                chrome.switch.clone(),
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

/// One repository row: icon, name, the branch in mono, and an empty tail the
/// status glyphs will fill.
fn repo_row(
    index: usize,
    row: &PanelRow,
    branch: Option<SharedString>,
    current: bool,
    switch: SwitchFn,
    row_height: Pixels,
    colors: ThemeColors,
) -> impl IntoElement {
    let path = row.path.clone();
    let key_path = row.path.clone();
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
    let foreground = if current {
        colors.selection_fg
    } else if row.missing {
        colors.muted
    } else {
        colors.text
    };
    let icon_color = if row.missing {
        colors.warning
    } else if current {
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
        .when(current, |row| {
            row.bg(colors.selection).child(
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
        .when(!current, |row| {
            row.hover(move |style| style.bg(colors.hover))
        })
        .on_click(move |_, window, cx| switch(path.clone(), window, cx))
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
                .text_color(if current {
                    colors.selection_sub
                } else {
                    colors.muted
                })
                .when_some(branch.filter(|_| !row.missing), |this, branch| {
                    this.child(branch)
                }),
        )
        // The status glyphs (changes, ahead/behind) join here.
        .child(
            div()
                .id(ElementId::NamedInteger(
                    "project-row-tail".into(),
                    index as u64,
                ))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .ml_auto(),
        )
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
    kbd: Option<String>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    colors: ThemeColors,
) -> impl IntoElement {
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
        if let Some(branch) = branch.filter(|_| !row.missing) {
            item = item.hint(branch);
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
                        workspace.open_new_project_dialog(window, cx)
                    })
                    .ok();
            }),
    ));
    entries
}

/// The centre of a project window whose repository folder is gone.
pub(crate) fn missing_state(
    name: SharedString,
    path: &std::path::Path,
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
                .debug_selector(|| "project-remove-missing".to_owned())
                .child(
                    Button::new("project-remove-missing")
                        .label(ui::t!("projects.missing.remove"))
                        .on_click(move |_, window, cx| on_remove(window, cx)),
                ),
        )
}
