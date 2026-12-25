//! The sidebar pane of the repository view: what a click, key or menu item on
//! a row does, the worktree panel, the loading of the sidebar's lists and the
//! drawing of the pane. The tree itself is drawn by `sidebar_tree.rs`.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, AnyElement, App, ClipboardItem, Context, Div, Entity, IntoElement, ParentElement,
    Pixels, Point, SharedString, StyleRefinement, Styled, Window,
};

use git_core::network::FetchOptions;
use git_core::{Error, RefKind};
use ui::metrics::FS_SM;
use ui::theme::ActiveTheme;
use ui::{
    menu, toast, MenuEntry, MenuItem, Scrollbar, SearchField, SegmentItem, Segmented, TreeNodeData,
    TreePr,
};

use crate::hosting_status::{HostingView, PrTrigger};
use crate::network_ops::Job;
use crate::pr_logic;
use crate::pr_panel::PrPanel;
use crate::project_panel;
use crate::projects::ProjectLayout;
use crate::ref_dialog::{RefDialogKind, RemoteEdit};
use crate::remote_accounts;
use crate::sidebar::{
    commit_for, read_sidebar_extras, shortcut_action, sidebar_menu_with_links, sidebar_nodes_with,
    worktree_menu, worktree_panel_rows, Expansion, PanelEvent, PanelState, RemoteDisplays,
    SidebarAction, SidebarActionHandler, SidebarExtras, SidebarMenuEntry, WorktreeAction,
    WorktreePanel,
};
use crate::sidebar_tree::SidebarRows;
use crate::worktrees_model::{WorktreeEntry, WorktreesModel};

use super::{RepositoryView, SidebarTab, ViewMode};

impl RepositoryView {
    /// The sidebar filter belongs to whatever the sidebar lists: branches and
    /// tags, or (in the Worktrees view) worktrees. Switching between them
    /// starts a fresh, empty filter with the matching placeholder.
    pub(super) fn sync_sidebar_filter(&mut self, cx: &mut Context<Self>) {
        let placeholder = if self.view == ViewMode::Worktrees {
            ui::t!("repo.sidebar.filter_worktrees")
        } else {
            ui::t!("repo.sidebar.filter_refs")
        };
        self.filter.clear();
        self.sidebar_filter.update(cx, |input, cx| {
            input.set_placeholder(placeholder, cx);
            input.set_text("", cx);
        });
    }

    /// The worktree panel's rows, in the order they are drawn.
    fn worktree_panel_paths(&self, cx: &App) -> Vec<PathBuf> {
        worktree_panel_rows(self.worktrees_model.read(cx).entries(), &self.filter)
            .into_iter()
            .map(|entry| entry.path().to_path_buf())
            .collect()
    }

    /// Everything the worktree panel reports: clicks, keys, the menu.
    fn worktree_panel_event(
        &mut self,
        event: PanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.worktrees_model.clone();
        let selected = model.read(cx).selected().map(|e| e.path().to_path_buf());
        match event {
            PanelEvent::Select(path) => model.update(cx, |model, cx| model.select(&path, cx)),
            PanelEvent::Switch(path) => {
                model.update(cx, |model, cx| model.switch_to(&path, window, cx));
            }
            PanelEvent::Menu(path, position) => {
                model.update(cx, |model, cx| model.select(&path, cx));
                self.open_worktree_menu(&path, position, window, cx);
            }
            PanelEvent::Move(delta) => {
                let paths = self.worktree_panel_paths(cx);
                if paths.is_empty() {
                    return;
                }
                let at = selected.and_then(|path| paths.iter().position(|p| *p == path));
                let next = match at {
                    Some(at) => at.saturating_add_signed(delta).min(paths.len() - 1),
                    None if delta < 0 => paths.len() - 1,
                    None => 0,
                };
                self.worktree_panel_scroll.scroll_to_item(next);
                model.update(cx, |model, cx| model.select(&paths[next], cx));
            }
            PanelEvent::Confirm => {
                if let Some(path) = selected {
                    model.update(cx, |model, cx| model.switch_to(&path, window, cx));
                }
            }
            PanelEvent::Delete => {
                // The main worktree cannot be removed.
                let removable = selected.filter(|path| {
                    model
                        .read(cx)
                        .entry(path)
                        .is_some_and(|entry| !entry.is_main())
                });
                if let Some(path) = removable {
                    self.worktrees
                        .update(cx, |worktrees, cx| worktrees.open_remove(&path, window, cx));
                }
            }
            PanelEvent::Leave => self.set_view(ViewMode::History, window, cx),
            PanelEvent::NewWorktree => {
                self.worktrees
                    .update(cx, |worktrees, cx| worktrees.focus_quick(window, cx));
            }
        }
    }

    /// The right-click menu of a worktree row.
    fn open_worktree_menu(
        &mut self,
        path: &Path,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.worktrees_model.read(cx).entry(path).cloned() else {
            return;
        };
        let view = cx.entity();
        let model = self.worktrees_model.clone();
        let entries: Vec<MenuEntry> = worktree_menu(&entry)
            .into_iter()
            .map(|item| {
                let Some(item) = item else {
                    return MenuEntry::Separator;
                };
                let mut menu_item = MenuItem::new(item.label)
                    .icon(item.icon)
                    .disabled(item.disabled);
                if item.danger {
                    menu_item = menu_item.danger();
                }
                let (view, model, path) = (view.clone(), model.clone(), path.to_path_buf());
                MenuEntry::Item(menu_item.action(move |window, cx| {
                    run_worktree_action(item.action, &path, &model, &view, window, cx);
                }))
            })
            .collect();
        menu::open_context_menu(position, entries, window, cx);
    }

    /// The panel that replaces the sidebar tree in the Worktrees view.
    fn worktree_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.worktrees_model.read(cx);
        let state = if model.error().is_some() {
            PanelState::Error
        } else if !model.is_loaded() {
            PanelState::Loading
        } else {
            PanelState::Ready
        };
        let rows: Vec<WorktreeEntry> = worktree_panel_rows(model.entries(), &self.filter)
            .into_iter()
            .cloned()
            .collect();
        let total = model.entries().len();
        let selected = model.selected().map(|entry| entry.path().to_path_buf());
        let view = cx.entity();
        WorktreePanel::new(
            state,
            rows,
            total,
            self.filter.clone(),
            selected,
            self.worktree_panel_focus.clone(),
            self.worktree_panel_scroll.clone(),
            move |event, window, cx| {
                view.update(cx, |view, cx| view.worktree_panel_event(event, window, cx));
            },
        )
        .into_any_element()
    }

    /// Flips the expansion of any expandable sidebar row, by key. `current`
    /// is the row's effective state as it was built.
    pub(crate) fn toggle_node(
        &mut self,
        key: &str,
        current: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // While filtering every expandable row is forced open. Recording a
        // flip here would silently change the state restored when the filter
        // is cleared, so expansion toggles are ignored until then.
        if !self.filter.trim().is_empty() {
            return;
        }
        self.sidebar.toggle(key, current);
        cx.notify();
        // The sidebar scrollbar reads the tree's scroll height a frame late: it
        // is built during render, before the tree lays out the new rows. Without
        // a second frame its vertical thumb keeps the old, shorter range and
        // cannot reach the rows a just-expanded folder added. Re-render once more
        // so it picks up the grown height.
        cx.on_next_frame(window, |_, _, cx| cx.notify());
    }

    /// A click or Space on a sidebar row, and Enter where no menu item takes it.
    pub(crate) fn activate_sidebar_row(
        &mut self,
        key: &SharedString,
        has_children: bool,
        expanded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(remote) = key.strip_prefix("addacc:") {
            // "Add account for <host>" is an action row, not a node to reveal.
            let remote = remote.to_owned();
            self.selected_node = Some(key.clone());
            self.run_sidebar_action(SidebarAction::AddAccountFor(remote), window, cx);
            cx.notify();
        } else if has_children {
            self.toggle_node(key, expanded, window, cx);
        } else {
            self.activate_node(key, cx);
        }
    }

    /// Click / Enter / Space on a leaf: selects it and reveals its commit in
    /// the history. Folders, remotes and sections only toggle, so they never
    /// reach this.
    fn activate_node(&mut self, key: &str, cx: &mut Context<Self>) {
        self.selected_node = Some(key.into());
        self.reveal_node(key, cx);
        cx.notify();
    }

    /// Jumps the history to the commit a leaf points at, when it has one.
    fn reveal_node(&mut self, key: &str, cx: &mut Context<Self>) {
        let oid = {
            let history = self.history.read(cx);
            commit_for(
                key,
                history.refs().unwrap_or(&[]),
                self.sidebar_extras.as_ref(),
            )
        };
        if let Some(oid) = oid {
            // A sidebar leaf always shows its commit in the history; the
            // Worktrees page is left when one of its rows is selected.
            if self.view == ViewMode::Worktrees {
                self.view = ViewMode::History;
                self.sync_sidebar_filter(cx);
            }
            self.history
                .update(cx, |history, cx| history.reveal_commit(oid, cx));
        }
    }

    /// Double-click: a worktree opens the Worktrees page; a local branch,
    /// remote branch or tag checks out through the same path as its menu.
    pub(crate) fn open_sidebar_node(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = key.strip_prefix("wt:") {
            let _ = path;
            self.set_view(ViewMode::Worktrees, window, cx);
            return;
        }
        let action = if let Some(name) = key.strip_prefix("local:") {
            Some(SidebarAction::CheckoutBranch(name.to_owned()))
        } else if let Some(name) = key.strip_prefix("rbranch:") {
            Some(SidebarAction::CheckoutRemoteBranch(name.to_owned()))
        } else {
            key.strip_prefix("tag:")
                .map(|name| SidebarAction::CheckoutTag(name.to_owned()))
        };
        if let Some(action) = action {
            self.run_sidebar_action(action, window, cx);
        }
    }

    /// Enter / F2 / Delete on a sidebar row: runs the menu item carrying that
    /// shortcut hint. Returns whether the row has one (and so took the key).
    pub(crate) fn run_sidebar_shortcut(
        &mut self,
        key: &str,
        hint: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let action = {
            let history = self.history.read(cx);
            shortcut_action(
                key,
                hint,
                history.head(),
                self.sidebar_extras.as_ref(),
                history.refs(),
                self.changes.read(cx).operation(),
            )
        };
        match action {
            Some(action) => {
                self.run_sidebar_action(action, window, cx);
                true
            }
            None => false,
        }
    }

    /// Right-click on a sidebar row: selects it (without the jump) and opens
    /// its kind's menu at the pointer. A kind without a menu does nothing.
    pub(crate) fn open_sidebar_menu(
        &mut self,
        key: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let links = self.host_links(cx);
        let operation = self.changes.read(cx).operation();
        let mut model = {
            let history = self.history.read(cx);
            sidebar_menu_with_links(
                key,
                history.head(),
                self.sidebar_extras.as_ref(),
                history.refs(),
                &links,
                operation,
            )
        };
        // "Create pull request…" for a local branch when a remote can take one.
        if let Some(branch) = key.strip_prefix("local:") {
            // The noun of the target the dialog will preselect for this branch.
            let targets = self.pr_targets(cx);
            let upstream = self.branch_upstream_remote(branch, cx);
            if let Some(target) = pr_logic::default_target(&targets, upstream.as_deref()) {
                crate::sidebar::with_create_pull_request(&mut model, branch, target.kind());
            }
        }
        if model.is_empty() {
            return;
        }
        self.selected_node = Some(key.into());
        let view = cx.entity();
        let handler: SidebarActionHandler = Rc::new(move |action, window, cx| {
            view.update(cx, |view, cx| view.run_sidebar_action(action, window, cx));
        });
        let entries: Vec<MenuEntry> = model
            .into_iter()
            .map(|entry| match entry {
                SidebarMenuEntry::Separator => MenuEntry::Separator,
                SidebarMenuEntry::Item(item) => {
                    MenuEntry::Item(item.into_menu_item(handler.clone()))
                }
            })
            .collect();
        menu::open_context_menu(position, entries, window, cx);
        cx.notify();
    }

    /// Runs one stage 7 sidebar action: the checkout/stash operations start at
    /// once, the rest open a dialog.
    pub(super) fn run_sidebar_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::None => {}
            SidebarAction::CopyText(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            SidebarAction::OpenUrl { url, host } => self.open_on_host(&url, &host, window, cx),
            SidebarAction::Refresh => {
                self.refresh(cx);
                self.worktrees
                    .update(cx, |worktrees, cx| worktrees.refresh(cx));
            }
            SidebarAction::CheckoutBranch(name) => {
                self.confirm_checkout_branch(name, window, cx);
            }
            SidebarAction::CreatePullRequest(branch) => {
                self.open_create_pr(Some(branch), window, cx);
            }
            SidebarAction::CheckoutRemoteBranch(remote) => {
                let label = remote.clone();
                self.confirm_checkout(
                    ui::t!("repo.checkout.title", name = label),
                    ui::t!("history.checkout_confirm.body_remote", name = label),
                    ui::t!("history.checkout_confirm.confirm_checkout"),
                    move |view, window, cx| {
                        view.checkout_guarded(
                            ui::t!("repo.checkout.title", name = label).to_string(),
                            move |repo| {
                                repo.checkout_remote(&remote)?;
                                Ok((
                                    ui::ToastKind::Ok,
                                    ui::t!("repo.checkout.done", name = label).to_string(),
                                ))
                            },
                            window,
                            cx,
                        );
                    },
                    window,
                    cx,
                );
            }
            SidebarAction::CheckoutTag(name) => {
                let target = {
                    let history = self.history.read(cx);
                    commit_for(
                        &format!("tag:{name}"),
                        history.refs().unwrap_or(&[]),
                        self.sidebar_extras.as_ref(),
                    )
                };
                let Some(target) = target else {
                    toast::show(
                        ui::ToastKind::Warn,
                        ui::t!("repo.toast.tag_no_commit"),
                        window,
                        cx,
                    );
                    return;
                };
                let label = name.clone();
                self.confirm_checkout(
                    ui::t!("repo.checkout.tag_title", name = label),
                    ui::t!("history.checkout_confirm.body_tag", name = label),
                    ui::t!("history.checkout_confirm.confirm_checkout"),
                    move |view, window, cx| {
                        view.checkout_guarded(
                            ui::t!("repo.checkout.tag_title", name = label).to_string(),
                            move |repo| {
                                repo.checkout_detached(target)?;
                                Ok((
                                    ui::ToastKind::Ok,
                                    ui::t!("repo.checkout.tag_done", name = label).to_string(),
                                ))
                            },
                            window,
                            cx,
                        );
                    },
                    window,
                    cx,
                );
            }
            SidebarAction::Merge(branch) => self.open_merge_dialog(branch, window, cx),
            SidebarAction::CreateBranchAt(oid) => {
                let card = self.card_for(oid, cx);
                self.open_ref_dialog(RefDialogKind::CreateBranch { card }, window, cx);
            }
            SidebarAction::RenameBranch(old) => {
                self.open_ref_dialog(RefDialogKind::RenameBranch { old }, window, cx);
            }
            SidebarAction::DeleteBranch(name) => {
                self.open_ref_dialog(
                    RefDialogKind::DeleteBranch { name, force: false },
                    window,
                    cx,
                );
            }
            SidebarAction::RenameTag(old) => {
                self.open_ref_dialog(RefDialogKind::RenameTag { old }, window, cx);
            }
            SidebarAction::DeleteTag(name) => {
                self.open_ref_dialog(RefDialogKind::DeleteTag { name }, window, cx);
            }
            SidebarAction::ApplyStash(index) => {
                self.run_repo_action(window, cx, move |repo| {
                    repo.stash_apply(index)?;
                    Ok((
                        ui::ToastKind::Ok,
                        ui::t!(
                            "repo.toast.stash_applied",
                            stash = format!("stash@{{{index}}}")
                        )
                        .to_string(),
                    ))
                });
            }
            SidebarAction::PopStash(index) => {
                self.run_repo_action(window, cx, move |repo| {
                    repo.stash_pop(index)?;
                    Ok((
                        ui::ToastKind::Ok,
                        ui::t!(
                            "repo.toast.stash_popped",
                            stash = format!("stash@{{{index}}}")
                        )
                        .to_string(),
                    ))
                });
            }
            SidebarAction::ViewStash(index) => {
                let oid = self
                    .sidebar_extras
                    .as_ref()
                    .and_then(|extras| extras.stashes.iter().find(|stash| stash.index == index))
                    .map(|stash| stash.oid);
                match oid {
                    Some(oid) => self.start_details(oid, cx),
                    None => {
                        toast::show(
                            ui::ToastKind::Warn,
                            ui::t!(
                                "repo.toast.stash_gone",
                                stash = format!("stash@{{{index}}}")
                            ),
                            window,
                            cx,
                        );
                    }
                }
            }
            SidebarAction::UpdateSubmodule(path) => {
                self.start_network_job(Job::UpdateSubmodule { path }, window, cx);
            }
            SidebarAction::OpenSubmodule(path) => {
                let folder = self.root.join(&path);
                self.workspace
                    .update(cx, |workspace, cx| {
                        workspace.open_repository_window(folder, window, cx);
                    })
                    .ok();
                toast::show(
                    ui::ToastKind::Ok,
                    ui::t!("repo.toast.opened_in_window", name = path),
                    window,
                    cx,
                );
            }
            SidebarAction::DropStash(index) => {
                let label = self
                    .sidebar_extras
                    .as_ref()
                    .and_then(|extras| {
                        extras
                            .stashes
                            .iter()
                            .find(|stash| stash.index == index)
                            .map(|stash| stash.message.clone())
                    })
                    .unwrap_or_else(|| format!("stash@{{{index}}}"));
                self.open_ref_dialog(RefDialogKind::DropStash { index, label }, window, cx);
            }
            SidebarAction::CreateTag => {
                // "Here" is the selected commit, as in the design, with HEAD
                // as the fallback when nothing is selected yet.
                let oid = self
                    .history
                    .read(cx)
                    .selected_commit()
                    .map(|commit| commit.id)
                    .or_else(|| self.head_oid(cx));
                let Some(oid) = oid else {
                    toast::show(
                        ui::ToastKind::Warn,
                        ui::t!("repo.toast.commit_before_tag"),
                        window,
                        cx,
                    );
                    return;
                };
                let card = self.card_for(oid, cx);
                self.open_ref_dialog(RefDialogKind::CreateTag { card }, window, cx);
            }
            SidebarAction::AddRemote => {
                self.open_ref_dialog(RefDialogKind::Remote { editing: None }, window, cx);
            }
            SidebarAction::RemoteAccount(name) => self.remote_account(name, window, cx),
            SidebarAction::AddAccountFor(name) => {
                let kind = self
                    .resolution_of(&name, cx)
                    .and_then(|r| match r.fetch.account {
                        remote_accounts::UrlAccount::NoAccount(kind) => Some(kind),
                        _ => None,
                    });
                if let Some(kind) = kind {
                    self.open_add_account_for(name, kind, window, cx);
                }
            }
            SidebarAction::RemotePushAccounts(_) => {
                toast::show(
                    ui::ToastKind::Info,
                    ui::t!("repo.toast.account_push_urls"),
                    window,
                    cx,
                );
            }
            SidebarAction::EditRemote(name) => {
                let url = self
                    .sidebar_extras
                    .as_ref()
                    .and_then(|extras| {
                        extras
                            .remote_urls
                            .iter()
                            .find(|(remote, _)| *remote == name)
                            .map(|(_, url)| url.clone())
                    })
                    .unwrap_or_default();
                self.open_ref_dialog(
                    RefDialogKind::Remote {
                        editing: Some(RemoteEdit { name, url }),
                    },
                    window,
                    cx,
                );
            }
            SidebarAction::RemoveRemote(name) => {
                self.open_ref_dialog(RefDialogKind::RemoveRemote { name }, window, cx);
            }
            SidebarAction::FetchRemote(name) => {
                self.start_network_job(
                    Job::Fetch(FetchOptions {
                        remote: Some(name),
                        tags: true,
                        prune: false,
                    }),
                    window,
                    cx,
                );
            }
            SidebarAction::FetchAll => self.fetch_remotes(window, cx),
            SidebarAction::FetchPrune => {
                self.start_network_job(
                    Job::Fetch(FetchOptions {
                        remote: None,
                        tags: true,
                        prune: true,
                    }),
                    window,
                    cx,
                );
            }
            SidebarAction::PushBranch(branch) => {
                let branch = Some(branch);
                self.start_network_job(Job::Push { branch }, window, cx);
            }
            SidebarAction::Pull => self.pull_branch(window, cx),
            SidebarAction::CreateTagAt(oid) => {
                let card = self.card_for(oid, cx);
                self.open_ref_dialog(RefDialogKind::CreateTag { card }, window, cx);
            }
            SidebarAction::CopyCommitMessage(oid) => self.copy_commit_message(oid, window, cx),
            SidebarAction::PushTag(tag) => {
                let remote = self.default_remote_name();
                self.start_network_job(Job::PushTag { remote, tag }, window, cx);
            }
            SidebarAction::PushTags => {
                let remote = self.default_remote_name();
                self.start_network_job(Job::PushTags { remote }, window, cx);
            }
            SidebarAction::DeleteRemoteBranch(name) => {
                let Some((remote, branch)) = name.split_once('/') else {
                    toast::show(
                        ui::ToastKind::Warn,
                        ui::t!("repo.toast.unknown_remote", name = name),
                        window,
                        cx,
                    );
                    return;
                };
                let remote = remote.to_owned();
                let branch = branch.to_owned();
                let view = cx.entity();
                let confirm = crate::read_settings(cx, |settings| settings.confirm_delete_branch);
                if !confirm {
                    self.start_network_job(
                        Job::DeleteRemoteBranch {
                            remote: remote.clone(),
                            branch: branch.clone(),
                        },
                        window,
                        cx,
                    );
                    return;
                }
                crate::confirm_dialog::open(
                    ui::t!("repo.delete_remote_branch.title", name = name),
                    ui::t!(
                        "repo.delete_remote_branch.body",
                        branch = branch,
                        remote = remote
                    ),
                    ui::t!("repo.delete_remote_branch.confirm"),
                    move |window, cx| {
                        view.update(cx, |view, cx| {
                            view.start_network_job(
                                Job::DeleteRemoteBranch {
                                    remote: remote.clone(),
                                    branch: branch.clone(),
                                },
                                window,
                                cx,
                            );
                        });
                    },
                    window,
                    cx,
                );
            }
            SidebarAction::SetUpstream(branch) => {
                let fallback = self.default_remote_name();
                self.run_ref_action(window, cx, move |repo| {
                    let remote = git_core::network::default_remote(repo)?
                        .unwrap_or_else(|| fallback.clone());
                    let upstream = format!("{remote}/{branch}");
                    let exists = repo.refs()?.iter().any(|reference| {
                        reference.kind == RefKind::RemoteBranch && reference.name == upstream
                    });
                    if !exists {
                        return Err(Error::Git {
                            command: "branch --set-upstream-to",
                            code: None,
                            stderr: ui::t!(
                                "repo.upstream.missing",
                                upstream = upstream,
                                branch = branch
                            )
                            .to_string(),
                        });
                    }
                    git_core::network::set_upstream(repo, &branch, &remote, &branch)?;
                    Ok((
                        ui::ToastKind::Ok,
                        ui::t!("repo.upstream.tracks", branch = branch, upstream = upstream)
                            .to_string(),
                    ))
                });
            }
            SidebarAction::ShowBranchCommits(name) => {
                self.show_branch_commits(name, window, cx);
            }
            SidebarAction::ShowAllCommits => {
                self.history
                    .update(cx, |history, cx| history.set_branch_filter(None, cx));
            }
            SidebarAction::ShowWorktrees => {
                self.set_view(ViewMode::Worktrees, window, cx);
            }
            SidebarAction::AddWorktree => {
                self.worktrees
                    .update(cx, |worktrees, cx| worktrees.open_add(window, cx));
            }
            SidebarAction::OpenWorktree(path) => {
                let label = path.clone();
                self.workspace
                    .update(cx, |workspace, cx| {
                        workspace.open_repository_window(PathBuf::from(path), window, cx);
                    })
                    .ok();
                toast::show(
                    ui::ToastKind::Ok,
                    ui::t!("repo.toast.opened_in_window", name = label),
                    window,
                    cx,
                );
            }
            SidebarAction::LockWorktree(path) => {
                let path = PathBuf::from(path);
                self.run_repo_action(window, cx, move |repo| {
                    repo.lock_worktree(&path, Some("locked manually"))?;
                    Ok((
                        ui::ToastKind::Ok,
                        ui::t!("repo.toast.worktree_locked", path = path.display()).to_string(),
                    ))
                });
            }
            SidebarAction::UnlockWorktree(path) => {
                let path = PathBuf::from(path);
                self.run_repo_action(window, cx, move |repo| {
                    repo.unlock_worktree(&path)?;
                    Ok((
                        ui::ToastKind::Ok,
                        ui::t!("repo.toast.worktree_unlocked", path = path.display()).to_string(),
                    ))
                });
            }
            SidebarAction::RenameWorktree(path) => {
                self.open_ref_dialog(
                    RefDialogKind::RenameWorktree {
                        from: PathBuf::from(path),
                    },
                    window,
                    cx,
                );
            }
            SidebarAction::RemoveWorktree(path) => {
                self.worktrees.update(cx, |worktrees, cx| {
                    worktrees.open_remove(Path::new(&path), window, cx);
                });
            }
            SidebarAction::PruneWorktrees => {
                self.run_repo_action(window, cx, |repo| {
                    repo.prune_worktrees()?;
                    Ok((
                        ui::ToastKind::Ok,
                        ui::t!("repo.toast.worktrees_pruned").to_string(),
                    ))
                });
            }
        }
    }

    /// Starts the sidebar's background load when the history first reports a
    /// root. Loading is once per root; `refresh` forces it again.
    pub(super) fn ensure_sidebar(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self
            .history
            .read(cx)
            .root()
            .map(std::path::Path::to_path_buf)
        else {
            return;
        };
        if self.sidebar_root.as_ref() == Some(&root) {
            return;
        }
        self.start_sidebar(root, cx);
    }

    /// Reads the four sidebar lists in the background. Each failure is logged
    /// and becomes an empty list for that section, so one failure never hides
    /// the others.
    pub(super) fn start_sidebar(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.sidebar_root = Some(root.clone());
        self.sidebar_generation = self.sidebar_generation.wrapping_add(1);
        let generation = self.sidebar_generation;
        self.sidebar_again = None;
        // Keep the lists that are already on screen. Clearing them here makes
        // the tree blink empty until the background read returns.
        let git = match &self.git {
            Ok(git) => git.clone(),
            Err(error) => {
                log::warn!("could not read the sidebar: {error}");
                self.sidebar_extras = Some(SidebarExtras::default());
                self.sidebar_extras_version = self.sidebar_extras_version.wrapping_add(1);
                return;
            }
        };
        self.sidebar_loading = true;
        #[cfg(test)]
        {
            self.sidebar_reads += 1;
        }
        cx.spawn(async move |this, cx| {
            let extras = cx
                .background_executor()
                .spawn(async move { read_sidebar_extras(git, &root) })
                .await;
            this.update(cx, |view, cx| {
                view.set_sidebar_extras(generation, extras, cx)
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn set_sidebar_extras(
        &mut self,
        generation: u64,
        extras: SidebarExtras,
        cx: &mut Context<Self>,
    ) {
        // A newer load owns the lists now; this older answer is stale.
        if generation != self.sidebar_generation {
            return;
        }
        self.sidebar_loading = false;
        // A remote renamed or removed since the last load takes its remembered
        // account along (or drops it).
        if let (Some(previous), Some(key)) = (&self.sidebar_extras, extras.common_dir.as_ref()) {
            let before: Vec<String> = previous.remotes.clone();
            let after = extras.remotes.clone();
            // An empty list may be a failed read, not a repository without
            // remotes: the explicit Remove remote path covers the last one.
            if before != after && !after.is_empty() {
                let key = key.display().to_string();
                crate::update_settings(cx, move |settings| {
                    settings.reconcile_remote_accounts(&key, &before, &after)
                });
            }
        }
        let targets = extras.remote_targets.clone();
        self.history
            .update(cx, |history, _| history.set_remote_targets(targets));
        self.sidebar_extras = Some(extras);
        self.sidebar_extras_version = self.sidebar_extras_version.wrapping_add(1);
        let trigger = std::mem::replace(&mut self.hosting_trigger, PrTrigger::Focus);
        self.hosting_sync(trigger, cx);
        cx.notify();
        if let Some(trigger) = self.sidebar_again.take() {
            if let Some(root) = self.sidebar_root.clone() {
                self.hosting_trigger = trigger;
                self.start_sidebar(root, cx);
            }
        }
    }

    pub(super) fn render_sidebar(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let worktrees_mode = self.view == ViewMode::Worktrees;
        let panel = worktrees_mode.then(|| self.worktree_panel(cx));
        // A project window starts the sidebar with its repositories.
        let project_panel = self
            .project
            .as_ref()
            .filter(|chrome| chrome.layout == ProjectLayout::Panel)
            .map(|chrome| {
                project_panel::panel(
                    chrome,
                    self.current_branch(cx).map(SharedString::from),
                    cx.theme().row_height,
                    colors,
                )
            });
        // The Repository / PRs tabs exist while a remote can take requests;
        // the PRs tab replaces the filter and the tree.
        self.sync_pr_targets(cx);
        let has_prs = self.pr_model.read(cx).has_target();
        let show_prs = has_prs && !worktrees_mode && self.sidebar_tab == SidebarTab::PullRequests;
        self.pr_model
            .update(cx, |model, cx| model.set_active(show_prs, cx));
        let tabs = (has_prs && !worktrees_mode).then(|| self.sidebar_tabs(cx));
        // The tree is not built while the worktree panel or the PR panel
        // stands in for it.
        let sidebar = if worktrees_mode || show_prs {
            Rc::default()
        } else {
            let remotes = self.remote_displays(cx);
            self.sidebar_rows(remotes, cx)
        };
        let nodes = &sidebar.nodes;
        let mut reveal = false;
        if let Some(index) = nodes.iter().position(|node| node.current) {
            // Reveal the checked-out branch only when it actually changes.
            // ScrollHandle re-applies a `scroll_to_item` on every prepaint, so
            // doing this each render would snap the list back to the current
            // branch forever, fighting a manual scroll and the rows a freshly
            // expanded folder adds. The key guards against that.
            let key = nodes[index].key.clone();
            if self.sidebar_revealed.as_ref() != Some(&key) {
                // ScrollHandle applies this during prepaint, so asking during
                // render lands on the rows that are about to be laid out.
                self.sidebar_scroll.scroll_to_item(index);
                self.sidebar_revealed = Some(key);
                reveal = true;
            }
        }
        let filtering = !self.filter.trim().is_empty();
        let no_matches = !worktrees_mode && !show_prs && filtering && nodes.is_empty();
        let tree = (!no_matches && !worktrees_mode && !show_prs).then(|| {
            let changed = self.sidebar_tree.update(cx, |tree, _| tree.show(&sidebar));
            let tree = self.sidebar_tree.clone();
            // New rows and a reveal both take a real layout of the tree in this
            // frame; otherwise the last frame's output is reused.
            if changed || reveal {
                tree.into_any_element()
            } else {
                tree.cached(StyleRefinement::default().size_full())
                    .into_any_element()
            }
        });

        div()
            .w(px(width))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            // GPUI flex columns lay their children out from the start instead
            // of stretching them: every row spans the sidebar explicitly, or
            // an auto-width filter field collapses to its icon.
            .items_start()
            .bg(colors.sidebar)
            .border_r_1()
            .border_color(colors.border)
            .when_some(project_panel, |this, panel| this.child(panel))
            .child(self.render_view_nav(cx))
            .when_some(tabs, |this, tabs| this.child(tabs))
            .when(!show_prs, |this| {
                this.child(div().w_full().px(px(10.)).pt(px(12.)).pb(px(8.)).child(
                    SearchField::new("sidebar-filter", self.sidebar_filter.clone()),
                ))
            })
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when_some(panel, |this, panel| this.child(panel))
                    .when(show_prs, |this| {
                        this.child(PrPanel::new(self.pr_model.clone()))
                    })
                    .when(no_matches, |this| {
                        this.child(
                            div()
                                .mx(px(6.))
                                .pl(px(6.))
                                .pr(px(8.))
                                .h(px(26.))
                                .flex()
                                .items_center()
                                .text_size(FS_SM)
                                .text_color(colors.muted)
                                .child(ui::t!("repo.sidebar.no_matches")),
                        )
                    })
                    .when_some(tree, |this, tree| {
                        // The tree scrolls both ways on one handle. The vertical
                        // bar overlays its right edge (an in-flow track would cut
                        // the row highlight short); the horizontal one sits below.
                        let vscroll = div().absolute().top_0().bottom_0().right_0();
                        this.child(
                            div()
                                .relative()
                                .w_full()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .child(tree)
                                .child(
                                    vscroll.child(
                                        Scrollbar::vertical(
                                            "sidebar-vscrollbar",
                                            self.sidebar_scroll.clone(),
                                        )
                                        .background(colors.sidebar),
                                    ),
                                ),
                        )
                        .child(Scrollbar::horizontal(
                            "sidebar-scrollbar",
                            self.sidebar_scroll.clone(),
                        ))
                    }),
            )
    }

    /// The Repository / PRs switch above the sidebar's filter field.
    fn sidebar_tabs(&self, cx: &Context<Self>) -> Div {
        let model = self.pr_model.read(cx);
        let short = model.kind().map_or_else(
            || pr_logic::noun_short(forge::ServiceKind::GitHub),
            pr_logic::noun_short,
        );
        let label = match model.open_count() {
            Some(count) => format!("{short} {count}"),
            None => short.to_string(),
        };
        let view = cx.entity();
        div().w_full().flex_none().px(px(10.)).pt(px(12.)).child(
            Segmented::new("sidebar-tabs")
                .items([
                    SegmentItem::new(ui::t!("sidebar.prs.tab_repository")),
                    SegmentItem::new(label),
                ])
                .selected(match self.sidebar_tab {
                    SidebarTab::Repository => 0,
                    SidebarTab::PullRequests => 1,
                })
                .on_select(move |index, _, cx| {
                    let tab = if index == 0 {
                        SidebarTab::Repository
                    } else {
                        SidebarTab::PullRequests
                    };
                    view.update(cx, |view, cx| view.set_sidebar_tab(tab, cx));
                }),
        )
    }

    pub(super) fn tree_nodes(
        &self,
        remotes: &RemoteDisplays,
        cx: &Context<Self>,
    ) -> Vec<TreeNodeData> {
        let history = self.history.read(cx);
        let mut nodes = sidebar_nodes_with(
            history.refs(),
            history.head(),
            self.sidebar_extras.as_ref(),
            remotes,
            &self.sidebar,
            &self.filter,
            self.selected_node.as_deref(),
        );
        // A local branch with a pull request carries its badge.
        for node in &mut nodes {
            let badge = node
                .key
                .strip_prefix("local:")
                .and_then(|name| self.hosting_view.badge(name));
            if let Some(badge) = badge {
                node.pr = Some(TreePr {
                    state: badge.state,
                    text: badge.text.clone(),
                    tooltip: badge.tooltip.clone(),
                });
            }
        }
        nodes
    }

    /// [`Self::tree_nodes`] with the row identities, built only when one of
    /// its inputs changed since the last frame.
    fn sidebar_rows(&mut self, remotes: RemoteDisplays, cx: &Context<Self>) -> Rc<SidebarRows> {
        let history = self.history.entity_id();
        let meta_version = self.history.read(cx).meta_version();
        if let Some((key, rows)) = &self.sidebar_cache {
            if key.history == history
                && key.meta_version == meta_version
                && key.extras_version == self.sidebar_extras_version
                && key.has_extras == self.sidebar_extras.is_some()
                && Arc::ptr_eq(&key.hosting, &self.hosting_view)
                && key.filter == self.filter
                && key.expansion == self.sidebar
                && key.selected == self.selected_node
                && key.remotes == remotes
            {
                return rows.clone();
            }
        }
        #[cfg(test)]
        {
            self.sidebar_builds += 1;
        }
        let nodes = self.tree_nodes(&remotes, cx);
        let rows = nodes
            .iter()
            .map(|node| (node.key.clone(), node.has_children, node.expanded))
            .collect();
        let built = Rc::new(SidebarRows { nodes, rows });
        let key = SidebarKey {
            history,
            meta_version,
            extras_version: self.sidebar_extras_version,
            has_extras: self.sidebar_extras.is_some(),
            hosting: self.hosting_view.clone(),
            filter: self.filter.clone(),
            expansion: self.sidebar.clone(),
            selected: self.selected_node.clone(),
            remotes,
        };
        self.sidebar_cache = Some((key, built.clone()));
        built
    }
}

/// Runs one item of a worktree's context menu.
fn run_worktree_action(
    action: WorktreeAction,
    path: &Path,
    model: &Entity<WorktreesModel>,
    view: &Entity<RepositoryView>,
    window: &mut Window,
    cx: &mut App,
) {
    match action {
        WorktreeAction::Switch => model.update(cx, |model, cx| model.switch_to(path, window, cx)),
        WorktreeAction::OpenInWindow => {
            model.update(cx, |model, cx| model.open_in_window(path, window, cx))
        }
        WorktreeAction::Reveal => model.update(cx, |model, cx| model.reveal(path, window, cx)),
        WorktreeAction::CopyPath => model.update(cx, |model, cx| model.copy_path(path, window, cx)),
        WorktreeAction::ToggleLock => {
            model.update(cx, |model, cx| model.toggle_lock(path, window, cx))
        }
        WorktreeAction::Remove => view.update(cx, |view, cx| {
            view.worktrees
                .update(cx, |worktrees, cx| worktrees.open_remove(path, window, cx));
        }),
    }
}

/// Every mutable input of [`RepositoryView::tree_nodes`].
pub(super) struct SidebarKey {
    history: gpui::EntityId,
    /// Stands for the refs and HEAD.
    meta_version: u64,
    /// Stands for the sidebar's own lists.
    extras_version: u64,
    has_extras: bool,
    hosting: Arc<HostingView>,
    filter: String,
    expansion: Expansion,
    selected: Option<SharedString>,
    remotes: RemoteDisplays,
}
