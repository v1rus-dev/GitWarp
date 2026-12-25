//! The sidebar's repository tree as a view of its own.
//!
//! The repository view redraws on every hover, scroll and key press in the
//! window. The tree has hundreds of rows, so it lives in an entity GPUI can
//! embed cached: its rows are built again only when they changed or when the
//! tree itself was touched.
//!
//! The rows themselves are built in `sidebar/tree.rs`.

use std::rc::Rc;

use gpui::{
    div, App, Context, IntoElement, ParentElement, Pixels, Point, Render, ScrollHandle,
    SharedString, Styled, WeakEntity, Window,
};

use ui::{Tree, TreeNodeData};

use crate::repo_view::RepositoryView;

/// The sidebar tree's rows, built together from one state of the repository.
#[derive(Default)]
pub(crate) struct SidebarRows {
    pub(crate) nodes: Vec<TreeNodeData>,
}

impl SidebarRows {
    /// A row's `(key, has_children, expanded)`, so a click, Enter/Space or ←/→
    /// can toggle any expandable node, not only the sections.
    fn row(&self, index: usize) -> Option<(SharedString, bool, bool)> {
        let node = self.nodes.get(index)?;
        Some((node.key.clone(), node.has_children, node.expanded))
    }
}

pub(crate) struct SidebarTree {
    rows: Rc<SidebarRows>,
    /// Shared with the sidebar's scrollbars, which the repository view draws.
    scroll: ScrollHandle,
    /// Weak: the repository view owns this one.
    view: WeakEntity<RepositoryView>,
    /// Times the tree was really built, for tests.
    #[cfg(test)]
    pub(crate) builds: usize,
}

impl SidebarTree {
    pub(crate) fn new(scroll: ScrollHandle, view: WeakEntity<RepositoryView>) -> Self {
        Self {
            rows: Rc::default(),
            scroll,
            view,
            #[cfg(test)]
            builds: 0,
        }
    }

    /// Takes the rows to draw and says whether they differ from the held ones.
    ///
    /// The repository view calls this while it renders, and GPUI drops a
    /// notify made during a draw, so notifying here would leave the old rows on
    /// screen. On `true` the caller must embed this view uncached in the same
    /// frame instead.
    #[must_use]
    pub(crate) fn show(&mut self, rows: &Rc<SidebarRows>) -> bool {
        if Rc::ptr_eq(&self.rows, rows) {
            return false;
        }
        self.rows = Rc::clone(rows);
        true
    }
}

impl Render for SidebarTree {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.builds += 1;
        }
        let sidebar = &self.rows;
        let view = &self.view;
        let activate = {
            let sidebar = sidebar.clone();
            let view = view.clone();
            move |index: usize, window: &mut Window, cx: &mut App| {
                let Some((key, has_children, expanded)) = sidebar.row(index) else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.activate_sidebar_row(&key, has_children, expanded, window, cx);
                })
                .ok();
            }
        };
        // Enter checks out a branch or tag row; every other row keeps the
        // activation Space gives (select, reveal, or toggle a folder).
        let confirm = {
            let activate = activate.clone();
            let sidebar = sidebar.clone();
            let view = view.clone();
            move |index: usize, window: &mut Window, cx: &mut App| {
                let Some((key, has_children, _)) = sidebar.row(index) else {
                    return;
                };
                let handled = !has_children
                    && view
                        .update(cx, |view, cx| {
                            view.run_sidebar_shortcut(&key, "Enter", window, cx)
                        })
                        .unwrap_or(false);
                if !handled {
                    activate(index, window, cx);
                }
            }
        };
        // F2 and Delete run the row menu's Rename / Delete item.
        let shortcut = |hint: &'static str| {
            let sidebar = sidebar.clone();
            let view = view.clone();
            move |index: usize, window: &mut Window, cx: &mut App| {
                let Some((key, _, _)) = sidebar.row(index) else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.run_sidebar_shortcut(&key, hint, window, cx);
                })
                .ok();
            }
        };
        let rename = shortcut("F2");
        let delete = shortcut("Del");
        // A right-click selects the row and opens its kind's menu at the
        // pointer; the sidebar keeps the keyboard focus.
        let context_menu = {
            let sidebar = sidebar.clone();
            let view = view.clone();
            move |index: usize, position: Point<Pixels>, window: &mut Window, cx: &mut App| {
                let Some((key, _, _)) = sidebar.row(index) else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.open_sidebar_menu(&key, position, window, cx);
                })
                .ok();
            }
        };
        // Double-clicking a worktree leaf opens the Worktrees page. A branch,
        // remote branch or tag checks out, asking first when the work tree is
        // dirty. A single click keeps selecting the row.
        let open = {
            let sidebar = sidebar.clone();
            let view = view.clone();
            move |index: usize, window: &mut Window, cx: &mut App| {
                let Some((key, _, _)) = sidebar.row(index) else {
                    return;
                };
                view.update(cx, |view, cx| view.open_sidebar_node(&key, window, cx))
                    .ok();
            }
        };
        // A click on a branch row's pull request badge opens its popover.
        let pr_click = {
            let sidebar = sidebar.clone();
            let view = view.clone();
            move |index: usize, position: Point<Pixels>, window: &mut Window, cx: &mut App| {
                let Some((key, _, _)) = sidebar.row(index) else {
                    return;
                };
                let Some(branch) = key.strip_prefix("local:") else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.open_pr_popover(branch, position, window, cx)
                })
                .ok();
            }
        };

        // A cached view is laid out as a root: a flex root of auto width would
        // shrink to its content, so the tree sits in a plain block.
        div().size_full().child(
            Tree::new("sidebar-tree", sidebar.nodes.clone())
                .horizontal_scroll()
                .scroll_handle(self.scroll.clone())
                .on_toggle(node_toggler(sidebar.clone(), view.clone()))
                .on_expand(node_toggler(sidebar.clone(), view.clone()))
                .on_collapse(node_toggler(sidebar.clone(), view.clone()))
                .on_activate(activate)
                .on_confirm(confirm)
                .on_rename(rename)
                .on_delete(delete)
                .on_open(open)
                .on_context_menu(context_menu)
                .on_pr_click(pr_click),
        )
    }
}

/// A click, Enter/Space or ←/→ on an expandable row flips its expansion.
fn node_toggler(
    sidebar: Rc<SidebarRows>,
    view: WeakEntity<RepositoryView>,
) -> impl Fn(usize, &mut Window, &mut App) + 'static {
    move |index, window, cx| {
        let Some((key, has_children, expanded)) = sidebar.row(index) else {
            return;
        };
        if !has_children {
            return;
        }
        view.update(cx, |view, cx| view.toggle_node(&key, expanded, window, cx))
            .ok();
    }
}
