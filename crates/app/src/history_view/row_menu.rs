//! The context menu of a history row and of its ref badges.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{App, ClipboardItem, SharedString, Window};

use forge::ServiceKind;
use ui::{menu, IconName, MenuEntry, MenuItem, RefKind};

use crate::ref_menus::{self, RefMenuCtx, RefMenuEntry, RefRow, RefRowKind};
use crate::ref_ops::{CommitCard, RefAction};
use crate::sidebar::SidebarAction;
use crate::web_links::HostLink;

use super::{BadgeSpec, RefActionHandler, SidebarActionHandler};

/// Adds one row-menu item that asks the shell to open a ref dialog.
#[allow(clippy::too_many_arguments)]
fn push_row_action(
    entries: &mut Vec<MenuEntry>,
    card: &CommitCard,
    on_action: &RefActionHandler,
    label: SharedString,
    icon: IconName,
    shortcut: Option<&str>,
    build: fn(CommitCard) -> RefAction,
    danger: bool,
) {
    let on_action = on_action.clone();
    let card = card.clone();
    let mut item = MenuItem::new(label).icon(icon);
    if let Some(shortcut) = shortcut {
        item = item.shortcut(shortcut.to_owned());
    }
    if danger {
        item = item.danger();
    }
    entries.push(MenuEntry::Item(item.action(move |window, cx| {
        on_action(build(card.clone()), window, cx);
    })));
}

/// A ref-menu model as UI-kit menu entries. Items dispatch their
/// [`SidebarAction`] through `handler`; a disabled item (no action) stays
/// shown but off.
pub(super) fn ref_menu_entries(
    model: Vec<RefMenuEntry>,
    handler: Option<SidebarActionHandler>,
) -> Vec<MenuEntry> {
    let handler = handler_or_open_url(handler);
    model
        .into_iter()
        .map(|entry| match entry {
            RefMenuEntry::Separator => MenuEntry::Separator,
            RefMenuEntry::Header { label, tools } => {
                let mut header = menu::MenuHeader::new(label);
                for tool in tools {
                    header = header.tool(
                        menu::MenuTool::new(tool.icon, tool.tooltip)
                            .selected(tool.selected)
                            .action(dispatch(handler.clone(), tool.action)),
                    );
                }
                MenuEntry::Header(header)
            }
            RefMenuEntry::Item(item) => MenuEntry::Item(item.into_menu_item(handler.clone())),
        })
        .collect()
}

/// The shell's sidebar-action handler, or, in a History without one, one that
/// just opens a link.
fn handler_or_open_url(handler: Option<SidebarActionHandler>) -> SidebarActionHandler {
    handler.unwrap_or_else(|| {
        Rc::new(|action, _, cx| {
            if let SidebarAction::OpenUrl { url, .. } = &action {
                cx.open_url(url);
            }
        })
    })
}

/// What a menu entry does when chosen.
fn dispatch(
    handler: SidebarActionHandler,
    action: SidebarAction,
) -> impl Fn(&mut Window, &mut App) + 'static {
    move |window, cx| handler(action.clone(), window, cx)
}

/// The ref row a badge stands for, or `None` for a badge that has no menu (a
/// detached HEAD, the "+N" overflow). A merged local/remote badge keeps its
/// remotes, so its menu shows one section per ref.
pub(super) fn badge_row(spec: &BadgeSpec) -> Option<RefRow> {
    let kind = match spec.kind {
        RefKind::Head if spec.label.as_ref() == "HEAD" => return None,
        RefKind::Head | RefKind::Local => RefRowKind::Local {
            head: spec.kind == RefKind::Head,
            remotes: spec.remotes.iter().map(|r| r.to_string()).collect(),
            // Only the row's hint reads these; a badge menu has no hint.
            ahead: 0,
            behind: 0,
        },
        RefKind::Remote => RefRowKind::Remote,
        RefKind::Tag => RefRowKind::Tag,
        _ => return None,
    };
    Some(RefRow {
        kind,
        name: spec.label.to_string(),
    })
}

/// Everything the history row menu is built from. The menu is pure data plus
/// callbacks, so its shape is testable without a window: one cascading row per
/// ref of the commit (see [`ref_menus`]), then the commit's own actions.
pub(super) struct RowMenu {
    pub(super) hash: String,
    pub(super) card: CommitCard,
    /// The commit's subject and `Name <email>`, for "Copy ›".
    pub(super) summary: String,
    pub(super) author: String,
    /// The branch "Reset … to here…" names; `HEAD` when detached.
    pub(super) reset_branch: String,
    /// The ref rows of the commit, in menu order.
    pub(super) rows: Vec<RefRow>,
    pub(super) ctx: Rc<RefMenuCtx>,
    /// The service "Create pull request…" names, per local branch with one.
    pub(super) pr_kinds: Rc<HashMap<String, ServiceKind>>,
    pub(super) on_action: RefActionHandler,
    pub(super) on_sidebar: Option<SidebarActionHandler>,
    /// The hosts the commit can be opened on.
    pub(super) open_links: Vec<HostLink>,
}

impl RowMenu {
    pub(super) fn entries(self: &Rc<Self>) -> Vec<MenuEntry> {
        let (shown, more) = ref_menus::split_overflow(&self.rows);
        let mut entries: Vec<MenuEntry> = shown
            .iter()
            .map(|row| MenuEntry::Item(self.ref_item(row)))
            .collect();
        if !more.is_empty() {
            let (this, shown_len) = (self.clone(), shown.len());
            entries.push(MenuEntry::Item(
                MenuItem::new(ui::t!("history.refmenu.more_refs", n = more.len()))
                    .icon(IconName::Branch)
                    .submenu(move || {
                        let mut rest = vec![MenuEntry::Filter {
                            placeholder: ui::t!("history.refmenu.filter_refs"),
                        }];
                        rest.extend(
                            this.rows[shown_len..]
                                .iter()
                                .map(|row| MenuEntry::Item(this.ref_item(row))),
                        );
                        rest
                    }),
            ));
        }
        if !entries.is_empty() {
            entries.push(MenuEntry::Separator);
        }
        let (card, on_action) = (&self.card, &self.on_action);
        push_row_action(
            &mut entries,
            card,
            on_action,
            ui::t!("history.menu.checkout_commit"),
            IconName::Check,
            None,
            RefAction::CheckoutCommit,
            false,
        );
        push_row_action(
            &mut entries,
            card,
            on_action,
            ui::t!("history.menu.create_branch_here"),
            IconName::Branch,
            Some("B"),
            RefAction::CreateBranch,
            false,
        );
        push_row_action(
            &mut entries,
            card,
            on_action,
            ui::t!("history.menu.create_tag_here"),
            IconName::Tag,
            None,
            RefAction::CreateTag,
            false,
        );
        entries.push(MenuEntry::Separator);
        push_row_action(
            &mut entries,
            card,
            on_action,
            ui::t!("history.menu.cherry_pick"),
            IconName::Undo,
            None,
            RefAction::CherryPick,
            false,
        );
        push_row_action(
            &mut entries,
            card,
            on_action,
            ui::t!("history.menu.revert_commit"),
            IconName::Undo,
            None,
            RefAction::Revert,
            false,
        );
        push_row_action(
            &mut entries,
            card,
            on_action,
            ui::t!("history.menu.reset_to_here", branch = self.reset_branch),
            IconName::Undo,
            None,
            RefAction::Reset,
            true,
        );
        entries.push(MenuEntry::Separator);
        let this = self.clone();
        entries.push(MenuEntry::Item(
            MenuItem::new(ui::t!("history.refmenu.copy"))
                .icon(IconName::Copy)
                .submenu(move || this.copy_entries()),
        ));
        self.push_open_items(&mut entries);
        entries
    }

    /// The row of one ref: its name, hint and a submenu with the ref's
    /// sections (the same entries a badge's right-click shows).
    fn ref_item(self: &Rc<Self>, row: &RefRow) -> MenuItem {
        let mut item = MenuItem::new(row.name.clone()).icon(row.icon());
        if row.is_head() {
            item = item.accent_icon();
        }
        if let Some(hint) = ref_menus::row_hint(row) {
            item = item.hint(hint);
        }
        let (row, this) = (row.clone(), self.clone());
        item.submenu(move || {
            ref_menu_entries(
                ref_menus::badge_sections(&this.ctx, &row, this.pr_kinds.get(&row.name).copied()),
                this.on_sidebar.clone(),
            )
        })
    }

    /// "Copy ›": the hash (also Ctrl+C on the selected row), the short hash,
    /// the subject, the full message, the author and a link per host.
    fn copy_entries(&self) -> Vec<MenuEntry> {
        let copy = |label: SharedString, text: String| {
            MenuItem::new(label).action(move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            })
        };
        let (handler, oid) = (self.on_sidebar.clone(), self.card.oid);
        let mut entries = vec![
            MenuEntry::Item(
                copy(ui::t!("history.refmenu.copy_hash"), self.hash.clone()).shortcut("Ctrl+C"),
            ),
            MenuEntry::Item(copy(
                ui::t!("history.refmenu.copy_short"),
                self.card.short.clone(),
            )),
            MenuEntry::Item(copy(
                ui::t!("history.refmenu.copy_subject"),
                self.summary.clone(),
            )),
            // The message is not loaded with the row: the shell reads it in the
            // background and copies it as written (`%B`).
            MenuEntry::Item(
                MenuItem::new(ui::t!("history.refmenu.copy_message")).action(move |window, cx| {
                    if let Some(handler) = &handler {
                        handler(SidebarAction::CopyCommitMessage(oid), window, cx);
                    }
                }),
            ),
            MenuEntry::Item(copy(
                ui::t!("history.refmenu.copy_author"),
                self.author.clone(),
            )),
        ];
        let several = self.open_links.len() > 1;
        for link in &self.open_links {
            let Some(url) = link.url(&forge::WebTarget::Commit(self.hash.clone())) else {
                continue;
            };
            let label = ui::t!("history.refmenu.copy_link", service = link.service_name());
            let label: SharedString = if several {
                format!("{label} ({})", link.remote()).into()
            } else {
                label
            };
            entries.push(MenuEntry::Item(copy(label, url)));
        }
        entries
    }

    /// "Open on <Service>" per host the commit can be opened on; the remote's
    /// name tells them apart when there are several.
    fn push_open_items(&self, entries: &mut Vec<MenuEntry>) {
        let several = self.open_links.len() > 1;
        for link in &self.open_links {
            let Some(url) = link.url(&forge::WebTarget::Commit(self.hash.clone())) else {
                continue;
            };
            let label = if several {
                ui::t!(
                    "history.menu.open_on_host_remote",
                    service = link.service_name(),
                    remote = link.remote()
                )
            } else {
                ui::t!("history.menu.open_on_host", service = link.service_name())
            };
            let action = SidebarAction::OpenUrl {
                url,
                host: link.host().to_owned(),
            };
            entries.push(MenuEntry::Item(
                MenuItem::new(label)
                    .icon(IconName::External)
                    .action(dispatch(
                        handler_or_open_url(self.on_sidebar.clone()),
                        action,
                    )),
            ));
        }
    }
}
