//! The sidebar model: the six sections, their expansion state, the filter and
//! the tree rows built from the repository's data.
//!
//! [`sidebar_nodes_with`] is a pure function of the loaded data, the expansion
//! overrides and the filter. [`RepositoryView`](crate::repo_view::RepositoryView)
//! only calls it while rendering; git never runs here.
//!
//! [`sidebar_tree`](crate::sidebar_tree) is another thing: the cached view that
//! draws these rows.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use git_core::{Git, Oid, Ref, RefKind, Repo, Stash, Submodule, Worktree};
use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, App, ElementId, FocusHandle, FontWeight, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Window,
};
use ui::actions::{Cancel, Confirm, SelectNext, SelectPrev, TreeDelete};
use ui::metrics::{FONT_MONO, FONT_UI, FS_BASE, FS_SM, FS_XS, R_SM};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{Button, Chip, CountPill, Icon, IconName, Skeleton, Tooltip};

pub use crate::menu_model::SidebarAction;
pub use crate::menu_model::SidebarMenuItem;
pub(crate) use crate::menu_model::{
    can_merge, can_push_tag, head_label, is_current, open_item, SidebarActionHandler,
};
use crate::remote_accounts::RemoteTargets;
use crate::worktree_glyphs::{main_worktree_tip, worktree_glyphs};
use crate::worktrees_model::WorktreeEntry;

mod menu;
mod tree;

pub use menu::{
    shortcut_action, sidebar_menu_with_links, with_create_pull_request, SidebarMenuEntry,
};
pub use tree::{sidebar_nodes_with, RemoteDisplays};

/// The six sidebar sections, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Local,
    Remotes,
    Tags,
    Stashes,
    Worktrees,
    Submodules,
}

impl Section {
    /// The key prefix of a section's tree node.
    fn key(self) -> &'static str {
        match self {
            Section::Local => "section:local",
            Section::Remotes => "section:remotes",
            Section::Tags => "section:tags",
            Section::Stashes => "section:stashes",
            Section::Worktrees => "section:worktrees",
            Section::Submodules => "section:submodules",
        }
    }
}

/// A section or remote with more direct children than this starts collapsed:
/// the tree is not virtualized, so a huge repository would otherwise build
/// every row on the first paint.
const MAX_DIRECT_CHILDREN: usize = 200;

/// The expansion overrides over the defaults. Sections, folders and remotes
/// start expanded (a section or remote with more than
/// [`MAX_DIRECT_CHILDREN`] direct children starts collapsed); a toggle stores
/// only the keys the user changed, so clearing the filter never loses them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Expansion {
    overrides: HashMap<SharedString, bool>,
}

impl Expansion {
    /// Whether `key` is expanded: the recorded override, else `default`.
    fn effective(&self, key: &str, default: bool) -> bool {
        self.overrides.get(key).copied().unwrap_or(default)
    }

    /// Flips the effective state of `key` and records it.
    pub fn toggle(&mut self, key: &str, current: bool) {
        self.overrides.insert(key.into(), !current);
    }
}

/// The lists the sidebar loads itself: everything the history view does not
/// already read.
#[derive(Clone, Debug, Default)]
pub struct SidebarExtras {
    pub remotes: Vec<String>,
    /// The fetch URL of every remote, for the Edit remote dialog.
    pub remote_urls: Vec<(String, String)>,
    /// Fetch and push URLs of every remote, for the account chips and menus.
    pub remote_targets: Vec<RemoteTargets>,
    /// The canonical common git dir: the key of the remembered remote accounts,
    /// shared by every worktree of the repository.
    pub common_dir: Option<PathBuf>,
    /// `user.signingkey`, for the tag dialog's signing option.
    pub signing_key: Option<String>,
    pub stashes: Vec<Stash>,
    pub worktrees: Vec<Worktree>,
    pub submodules: Vec<Submodule>,
}

/// Reads the four sidebar lists off the UI thread. One failing list is logged
/// and stays empty, so it never hides the others.
pub(crate) fn read_sidebar_extras(git: Arc<Git>, root: &Path) -> SidebarExtras {
    let repo = match Repo::open(git, root) {
        Ok(repo) => repo,
        Err(error) => {
            log::warn!("could not open the repository for the sidebar: {error}");
            return SidebarExtras::default();
        }
    };
    let remotes = repo.remotes().unwrap_or_else(|error| {
        log::warn!("could not list the remotes: {error}");
        Vec::new()
    });
    let remote_urls: Vec<(String, String)> = remotes
        .iter()
        .filter_map(|name| match repo.remote_url(name) {
            Ok(Some(url)) => Some((name.clone(), url)),
            Ok(None) => None,
            Err(error) => {
                log::warn!("could not read the URL of {name}: {error}");
                None
            }
        })
        .collect();
    let remote_targets = remote_urls
        .iter()
        .map(|(name, fetch_url)| RemoteTargets {
            name: name.clone(),
            fetch_url: fetch_url.clone(),
            push_urls: repo.remote_push_urls(name).unwrap_or_else(|error| {
                log::warn!("could not read the push URLs of {name}: {error}");
                Vec::new()
            }),
        })
        .collect();
    let common_dir = git_core::common_dir(&repo)
        .map_err(|error| log::warn!("could not find the common git dir: {error}"))
        .ok();
    let signing_key = repo.signing_key().unwrap_or_else(|error| {
        log::warn!("could not read the signing key: {error}");
        None
    });
    let stashes = repo.stashes().unwrap_or_else(|error| {
        log::warn!("could not list the stashes: {error}");
        Vec::new()
    });
    let worktrees = repo.worktrees().unwrap_or_else(|error| {
        log::warn!("could not list the worktrees: {error}");
        Vec::new()
    });
    let submodules = repo.submodules().unwrap_or_else(|error| {
        log::warn!("could not list the submodules: {error}");
        Vec::new()
    });
    SidebarExtras {
        remotes,
        remote_urls,
        remote_targets,
        common_dir,
        signing_key,
        stashes,
        worktrees,
        submodules,
    }
}

/// The commit a sidebar leaf reveals in the history, if it has one.
///
/// `local:`, `rbranch:` and `tag:` resolve through the refs, `stash:` through
/// the stashes and `wt:` through the worktrees; everything else (folders,
/// remotes, sections, submodules) and a stale key whose entry is gone has no
/// commit.
pub fn commit_for(key: &str, refs: &[Ref], extras: Option<&SidebarExtras>) -> Option<Oid> {
    if let Some(name) = key.strip_prefix("local:") {
        return refs
            .iter()
            .find(|reference| reference.kind == RefKind::LocalBranch && reference.name == name)
            .map(|reference| reference.target);
    }
    if let Some(name) = key.strip_prefix("rbranch:") {
        return refs
            .iter()
            .find(|reference| reference.kind == RefKind::RemoteBranch && reference.name == name)
            .map(|reference| reference.target);
    }
    if let Some(name) = key.strip_prefix("tag:") {
        return refs
            .iter()
            .find(|reference| reference.kind == RefKind::Tag && reference.name == name)
            .map(|reference| reference.target);
    }
    if let Some(index) = key.strip_prefix("stash:") {
        let index: usize = index.parse().ok()?;
        return extras?
            .stashes
            .iter()
            .find(|stash| stash.index == index)
            .map(|stash| stash.oid);
    }
    if let Some(path) = key.strip_prefix("wt:") {
        return extras?
            .worktrees
            .iter()
            .find(|worktree| worktree.path.display().to_string() == path)
            .and_then(|worktree| worktree.head);
    }
    None
}

// ----- the Worktrees view's panel -----

/// The rows of the worktree panel: those whose folder name or branch contain
/// `query` (case-insensitive), the main worktree pinned first and the rest by
/// recency (the model's order breaks ties).
pub fn worktree_panel_rows<'a>(
    entries: &'a [WorktreeEntry],
    query: &str,
) -> Vec<&'a WorktreeEntry> {
    let query = query.trim().to_lowercase();
    let mut rows: Vec<&WorktreeEntry> = entries
        .iter()
        .filter(|entry| {
            query.is_empty()
                || format!("{} {}", entry.name(), entry.branch().unwrap_or(""))
                    .to_lowercase()
                    .contains(&query)
        })
        .collect();
    // `sort_by_key` is stable: equal recency keeps the model's order.
    rows.sort_by_key(|entry| (!entry.is_main(), Reverse(entry.last_used.unwrap_or(0))));
    rows
}

/// What a worktree's context menu item does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeAction {
    Switch,
    OpenInWindow,
    Reveal,
    CopyPath,
    ToggleLock,
    Remove,
}

/// One item of a worktree's context menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeMenuItem {
    pub action: WorktreeAction,
    pub label: SharedString,
    pub icon: IconName,
    pub disabled: bool,
    pub danger: bool,
}

/// The context menu of `entry`; `None` is the separator. The disabled rules
/// are the design's: switching needs another, existing folder; locking and
/// removing never apply to the main worktree, locking not to a missing one.
pub fn worktree_menu(entry: &WorktreeEntry) -> Vec<Option<WorktreeMenuItem>> {
    let item = |action, label, icon, disabled, danger| {
        Some(WorktreeMenuItem {
            action,
            label,
            icon,
            disabled,
            danger,
        })
    };
    vec![
        item(
            WorktreeAction::Switch,
            ui::t!("sidebar.worktree_menu.switch"),
            IconName::Worktree,
            entry.is_current() || entry.missing,
            false,
        ),
        item(
            WorktreeAction::OpenInWindow,
            ui::t!("sidebar.worktree_menu.open_in_window"),
            IconName::Sidebar,
            entry.missing,
            false,
        ),
        item(
            WorktreeAction::Reveal,
            ui::t!("sidebar.worktree_menu.reveal"),
            IconName::Folder,
            entry.missing,
            false,
        ),
        item(
            WorktreeAction::CopyPath,
            ui::t!("sidebar.worktree_menu.copy_path"),
            IconName::Copy,
            false,
            false,
        ),
        None,
        item(
            WorktreeAction::ToggleLock,
            if entry.locked().is_some() {
                ui::t!("sidebar.worktree_menu.unlock")
            } else {
                ui::t!("sidebar.worktree_menu.lock")
            },
            IconName::Lock,
            entry.is_main() || entry.missing,
            false,
        ),
        item(
            WorktreeAction::Remove,
            ui::t!("sidebar.worktree_menu.remove"),
            IconName::Trash,
            entry.is_main(),
            true,
        ),
    ]
}

/// What the panel reports to its owner.
#[derive(Clone, Debug)]
pub enum PanelEvent {
    /// A click: show this worktree in the detail pane.
    Select(PathBuf),
    /// A double-click: switch to this worktree.
    Switch(PathBuf),
    /// A right-click, with the pointer position.
    Menu(PathBuf, Point<Pixels>),
    /// ↓ / ↑: move the selection.
    Move(isize),
    /// Enter: switch to the selected worktree.
    Confirm,
    /// Del: remove the selected worktree.
    Delete,
    /// Esc: leave the Worktrees view.
    Leave,
    /// "New worktree…".
    NewWorktree,
}

/// What the panel shows instead of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelState {
    Loading,
    Error,
    Ready,
}

type PanelHandler = Rc<dyn Fn(PanelEvent, &mut Window, &mut App) + 'static>;

/// The worktree list that replaces the sidebar tree in the Worktrees view.
#[derive(IntoElement)]
pub struct WorktreePanel {
    state: PanelState,
    /// The visible rows, already filtered and ordered.
    rows: Vec<WorktreeEntry>,
    /// Every worktree, for the header count.
    total: usize,
    query: String,
    selected: Option<PathBuf>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    on_event: PanelHandler,
}

impl WorktreePanel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: PanelState,
        rows: Vec<WorktreeEntry>,
        total: usize,
        query: String,
        selected: Option<PathBuf>,
        focus: FocusHandle,
        scroll: ScrollHandle,
        on_event: impl Fn(PanelEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            state,
            rows,
            total,
            query,
            selected,
            focus,
            scroll,
            on_event: Rc::new(on_event),
        }
    }
}

impl RenderOnce for WorktreePanel {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors;
        let ring_visible = ui::focus::focus_visible(&self.focus, window, cx);

        let mut root = div()
            .id("worktree-panel")
            .debug_selector(|| "worktree-panel".to_string())
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            // `ui-tree` carries the Delete binding; ←/→/Space/F2 are not
            // handled here and do nothing.
            .key_context("ui-tree")
            .track_focus(&self.focus);
        {
            let on_event = self.on_event.clone();
            root = root.on_action(move |_: &SelectNext, window: &mut Window, cx: &mut App| {
                on_event(PanelEvent::Move(1), window, cx)
            });
        }
        {
            let on_event = self.on_event.clone();
            root = root.on_action(move |_: &SelectPrev, window: &mut Window, cx: &mut App| {
                on_event(PanelEvent::Move(-1), window, cx)
            });
        }
        {
            let on_event = self.on_event.clone();
            root = root.on_action(move |_: &Confirm, window: &mut Window, cx: &mut App| {
                on_event(PanelEvent::Confirm, window, cx)
            });
        }
        {
            let on_event = self.on_event.clone();
            root = root.on_action(move |_: &TreeDelete, window: &mut Window, cx: &mut App| {
                on_event(PanelEvent::Delete, window, cx)
            });
        }
        {
            let on_event = self.on_event.clone();
            root = root.on_action(move |_: &Cancel, window: &mut Window, cx: &mut App| {
                on_event(PanelEvent::Leave, window, cx)
            });
        }

        // Header: WORKTREES + count.
        let mut header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .pt(px(10.))
            .pb(px(4.))
            .text_size(FS_XS)
            .font_weight(FontWeight::BOLD)
            .text_color(colors.muted)
            .child(ui::t!("sidebar.panel.header"));
        if self.state == PanelState::Ready {
            header = header.child(CountPill::new(self.total.to_string()));
        }
        // Design: while loading or failed only the skeleton / message shows,
        // no WORKTREES header and no "New worktree…" button.
        if self.state == PanelState::Ready {
            root = root.child(header);
        }

        let message = |text: SharedString| {
            div()
                .px(px(12.))
                .py(px(16.))
                .text_size(FS_SM)
                .text_color(colors.muted)
                .child(text)
        };
        let body = match self.state {
            PanelState::Loading => div()
                .id("worktree-panel-loading")
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(10.))
                .px(px(12.))
                .py(px(16.))
                .children(
                    [180., 140., 170., 150.]
                        .into_iter()
                        .enumerate()
                        .map(|(i, w)| Skeleton::new(("worktree-panel-skeleton", i), px(w))),
                )
                .into_any_element(),
            PanelState::Error => div()
                .flex_1()
                .min_h_0()
                .child(message(ui::t!("sidebar.panel.error")))
                .into_any_element(),
            PanelState::Ready if self.rows.is_empty() => div()
                .flex_1()
                .min_h_0()
                .child(message(ui::t!(
                    "sidebar.panel.no_match",
                    query = self.query.trim()
                )))
                .into_any_element(),
            PanelState::Ready => {
                let mut list = div()
                    .id("worktree-panel-list")
                    // Shrinks to scroll but does not grow: "New worktree…"
                    // sits right under the rows (design `.add-row`).
                    .flex_initial()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll);
                let pinned = self.rows.first().is_some_and(WorktreeEntry::is_main);
                for (index, entry) in self.rows.iter().enumerate() {
                    let selected = self.selected.as_deref() == Some(entry.path());
                    let row = worktree_row(
                        index,
                        entry,
                        selected,
                        selected && ring_visible,
                        &self.focus,
                        &self.on_event,
                        colors,
                        cx,
                    );
                    // The divider below the pinned main worktree lives in the
                    // same list child, so scroll-to-item indexes stay rows.
                    let divider = pinned && index == 0 && self.rows.len() > 1;
                    list =
                        list.child(div().flex_none().flex().flex_col().child(row).when(
                            divider,
                            |this| {
                                this.child(div().h(px(1.)).mx(px(14.)).my(px(4.)).bg(colors.border))
                            },
                        ));
                }
                list.into_any_element()
            }
        };
        root = root.child(body);

        // "New worktree…" focuses the quick-create input of the centre pane.
        if self.state != PanelState::Ready {
            return root;
        }
        let on_event = self.on_event.clone();
        root.child(
            div().flex_none().px(px(8.)).pt(px(6.)).pb(px(8.)).child(
                div().w_full().child(
                    Button::new("worktree-panel-new")
                        .icon(IconName::Plus)
                        .label(ui::t!("sidebar.panel.new"))
                        .on_click(move |_, window, cx| {
                            on_event(PanelEvent::NewWorktree, window, cx)
                        }),
                ),
            ),
        )
    }
}

#[allow(clippy::too_many_arguments)]
/// One two-line row: name (and the "default" chip) over the branch, status
/// glyphs at the end. The current worktree has the accent bar and a bold
/// name; the selected one the selection background; the two are independent.
fn worktree_row(
    index: usize,
    entry: &WorktreeEntry,
    selected: bool,
    ring: bool,
    focus: &FocusHandle,
    on_event: &PanelHandler,
    colors: ThemeColors,
    cx: &App,
) -> impl IntoElement {
    let main = entry.is_main();
    let current = entry.is_current();
    let missing = entry.missing;
    let path = entry.path().to_path_buf();
    let foreground = if selected {
        colors.selection_fg
    } else if missing {
        colors.muted
    } else {
        colors.text
    };
    let secondary = if selected {
        colors.selection_sub
    } else {
        colors.muted
    };
    let icon_color = if selected {
        if main {
            colors.selection_sub
        } else {
            colors.selection_fg
        }
    } else if main || current {
        colors.accent
    } else {
        colors.muted
    };

    let mut name = div()
        .min_w_0()
        .truncate()
        .font_weight(if current {
            FontWeight::BOLD
        } else {
            FontWeight::SEMIBOLD
        })
        .child(entry.name());
    if missing {
        name = name.line_through();
    }
    let branch = div()
        .min_w_0()
        .truncate()
        .font_family(FONT_MONO)
        .text_size(FS_SM)
        .text_color(secondary)
        .child(match entry.branch() {
            Some(branch) => SharedString::from(branch.to_owned()),
            None => ui::t!("sidebar.panel.detached_head"),
        });

    let id = format!("worktree-row-{index}");
    let mut row = div()
        .id(ElementId::named_usize("worktree-row", index))
        .debug_selector({
            let id = id.clone();
            move || id.clone()
        })
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .min_h(px(40.))
        .mx(px(6.))
        .px(px(8.))
        .py(px(4.))
        .rounded(R_SM)
        .font_family(FONT_UI)
        .text_size(FS_BASE)
        .text_color(foreground)
        .child(
            div().flex_none().child(
                Icon::new(if main {
                    IconName::Git
                } else {
                    IconName::Worktree
                })
                .size(px(14.))
                .color(icon_color),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(name)
                        .when(main, |this| {
                            this.child(div().flex_none().child(Chip::new(
                                ElementId::named_usize("worktree-row-default", index),
                                ui::t!("sidebar.panel.default"),
                            )))
                        }),
                )
                .child(branch),
        )
        .child(worktree_glyphs(&id, entry, selected, colors));

    if main {
        row = row.tooltip(Tooltip::text(main_worktree_tip()));
    }
    if current {
        row = row.child(
            div()
                .absolute()
                .left(px(-4.))
                .top(px(4.))
                .bottom(px(4.))
                .w(px(2.))
                .rounded(px(1.))
                .bg(colors.accent),
        );
    }
    if selected {
        row = row.bg(colors.selection);
    } else {
        let hover = colors.hover;
        row = row.hover(move |style| style.bg(hover));
    }
    if ring {
        row = row.child(ui::focus::focus_ring(
            ui::focus::RingOffset::Inset2,
            R_SM,
            cx,
        ));
    }
    {
        let on_event = on_event.clone();
        let focus = focus.clone();
        let path = path.clone();
        row = row.on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                // The panel keeps the keyboard even when a menu or dialog
                // opens from the handler.
                window.focus(&focus, cx);
                if event.click_count >= 2 {
                    on_event(PanelEvent::Switch(path.clone()), window, cx);
                } else {
                    on_event(PanelEvent::Select(path.clone()), window, cx);
                }
                window.prevent_default();
            },
        );
    }
    {
        let on_event = on_event.clone();
        let focus = focus.clone();
        row = row.on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                window.focus(&focus, cx);
                on_event(PanelEvent::Menu(path.clone(), event.position), window, cx);
                window.prevent_default();
            },
        );
    }
    row
}

#[cfg(test)]
mod tests;
