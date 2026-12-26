//! The sidebar's context menus: the entries of each row and their shortcuts.

use git_core::{Head, Operation, Ref, RefKind, SubmoduleState};
use ui::IconName;

use super::{
    can_merge, can_push_tag, head_label, is_current, open_item, SidebarAction, SidebarExtras,
    SidebarMenuItem,
};
use crate::remote_accounts::{self, RemoteTargets};
use crate::web_links::{self, HostLink};

/// One row of a sidebar context menu: an item or a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SidebarMenuEntry {
    Item(SidebarMenuItem),
    Separator,
}

impl SidebarMenuEntry {
    fn shortcut(self, hint: &str) -> Self {
        match self {
            SidebarMenuEntry::Item(mut item) => {
                item.shortcut = Some(hint.to_owned());
                SidebarMenuEntry::Item(item)
            }
            other => other,
        }
    }

    fn danger(self) -> Self {
        match self {
            SidebarMenuEntry::Item(mut item) => {
                item.danger = true;
                SidebarMenuEntry::Item(item)
            }
            other => other,
        }
    }

    /// An item is enabled exactly when it has an action.
    fn action(self, action: SidebarAction) -> Self {
        match self {
            SidebarMenuEntry::Item(mut item) => {
                item.action = action;
                SidebarMenuEntry::Item(item)
            }
            other => other,
        }
    }

    /// [`Self::action`] for an action that is only available in some states.
    fn maybe_action(self, action: Option<SidebarAction>) -> Self {
        match action {
            Some(action) => self.action(action),
            None => self,
        }
    }
}

/// The context menu of a sidebar node, in the design's order, or an empty list
/// for a node that has none (the other sections, folders and unknown keys).
///
/// `head` is the current branch name (`Head::Branch`), or `HEAD` when detached
/// or still loading; `extras` supplies the worktree's lock state; `refs`
/// resolves a tag's commit for "Create branch here…"; `operation` is the one
/// the repository is stopped in (Merge is disabled while there is one).
pub(super) fn sidebar_menu(
    key: &str,
    head: Option<&Head>,
    extras: Option<&SidebarExtras>,
    refs: Option<&[Ref]>,
    operation: Operation,
) -> Vec<SidebarMenuEntry> {
    sidebar_menu_with_links(key, head, extras, refs, &[], operation)
}

/// The sidebar's "Open on <Service>" entry.
fn open_on_host(link: &HostLink, target: &forge::WebTarget) -> Option<SidebarMenuEntry> {
    open_item(
        link,
        target,
        ui::t!("sidebar.menu.open_on_host", service = link.service_name()),
    )
    .map(SidebarMenuEntry::Item)
}

/// [`sidebar_menu`] plus the "Open on <Service>" items of the repository's
/// hosts (`links`, see [`web_links::host_links`]); an empty list hides them.
pub fn sidebar_menu_with_links(
    key: &str,
    head: Option<&Head>,
    extras: Option<&SidebarExtras>,
    refs: Option<&[Ref]>,
    links: &[HostLink],
    operation: Operation,
) -> Vec<SidebarMenuEntry> {
    let targets: &[RemoteTargets] = extras.map_or(&[], |e| &e.remote_targets);
    // The branch's own page on its host; hidden without a host, and for a
    // local branch without an upstream.
    let branch_open = |key: &str| {
        let (link, target) = web_links::branch_target(links, targets, refs.unwrap_or(&[]), key)?;
        open_on_host(link, &target)
    };
    let can_merge = can_merge(head, operation);
    let head_name = head_label(head);
    // Stage 7 wires checkout, rename/delete and the stash/remote dialogs; the
    // network (stage 8), worktree (stage 9) and merge/rebase (stage 12) items
    // stay shown-but-disabled.
    if let Some(name) = key.strip_prefix("local:") {
        let current = is_current(head, name);
        let mut entries = vec![
            item(&ui::t!("sidebar.menu.checkout"), IconName::Check)
                .shortcut("Enter")
                .maybe_action((!current).then(|| SidebarAction::CheckoutBranch(name.to_owned()))),
            item(
                &ui::t!("sidebar.menu.show_commits_of", name = name),
                IconName::Branch,
            )
            .action(SidebarAction::ShowBranchCommits(name.to_owned())),
            item(
                &ui::t!("sidebar.menu.merge_into", name = name, head = head_name),
                IconName::Merge,
            )
            .maybe_action((can_merge && !current).then(|| SidebarAction::Merge(name.to_owned()))),
            item(
                &ui::t!("sidebar.menu.rebase_onto", name = name, head = head_name),
                IconName::Branch,
            ),
            SidebarMenuEntry::Separator,
            item(&ui::t!("sidebar.menu.rename"), IconName::Edit)
                .shortcut("F2")
                .action(SidebarAction::RenameBranch(name.to_owned())),
            item(&ui::t!("sidebar.menu.set_upstream"), IconName::Link)
                .action(SidebarAction::SetUpstream(name.to_owned())),
            item(&ui::t!("sidebar.menu.delete_branch"), IconName::Trash)
                .danger()
                .shortcut("Del")
                .maybe_action((!current).then(|| SidebarAction::DeleteBranch(name.to_owned()))),
            SidebarMenuEntry::Separator,
        ];
        if let Some(open) = branch_open(key) {
            entries.push(open);
            entries.push(SidebarMenuEntry::Separator);
        }
        entries.push(
            item(&ui::t!("sidebar.menu.copy_branch_name"), IconName::Copy)
                .action(SidebarAction::CopyText(name.to_owned())),
        );
        return entries;
    }
    if let Some(name) = key.strip_prefix("rbranch:") {
        let mut entries = vec![
            item(
                &ui::t!("sidebar.menu.checkout_as_local_branch"),
                IconName::Check,
            )
            .shortcut("Enter")
            .action(SidebarAction::CheckoutRemoteBranch(name.to_owned())),
            item(
                &ui::t!("sidebar.menu.show_commits_of", name = name),
                IconName::Branch,
            )
            .action(SidebarAction::ShowBranchCommits(name.to_owned())),
            item(
                &ui::t!("sidebar.menu.merge_into", name = name, head = head_name),
                IconName::Merge,
            )
            .maybe_action(can_merge.then(|| SidebarAction::Merge(name.to_owned()))),
            SidebarMenuEntry::Separator,
            item(
                &ui::t!("sidebar.menu.delete_remote_branch"),
                IconName::Trash,
            )
            .danger()
            .action(SidebarAction::DeleteRemoteBranch(name.to_owned())),
        ];
        // Set apart from the group above only when there is something to set apart.
        if let Some(open) = branch_open(key) {
            entries.push(SidebarMenuEntry::Separator);
            entries.push(open);
            entries.push(SidebarMenuEntry::Separator);
        }
        entries.push(
            item(&ui::t!("sidebar.menu.copy_branch_name"), IconName::Copy)
                .action(SidebarAction::CopyText(name.to_owned())),
        );
        return entries;
    }
    if let Some(name) = key.strip_prefix("tag:") {
        let target = refs.and_then(|refs| {
            refs.iter()
                .find(|r| r.kind == RefKind::Tag && r.name == name)
                .map(|r| r.target)
        });
        let mut entries = vec![
            item(&ui::t!("sidebar.menu.checkout"), IconName::Check)
                .shortcut("Enter")
                .action(SidebarAction::CheckoutTag(name.to_owned())),
            item(&ui::t!("sidebar.menu.create_branch_here"), IconName::Branch)
                .maybe_action(target.map(SidebarAction::CreateBranchAt)),
        ];
        // Hidden without a remote, like the History's tag menu.
        if can_push_tag(&remote_names(extras)) {
            entries.push(
                item(&ui::t!("sidebar.menu.push_tag_to_origin"), IconName::Up)
                    .action(SidebarAction::PushTag(name.to_owned())),
            );
        }
        entries.push(SidebarMenuEntry::Separator);
        // Tags are opened on the first host (the upstream's, else origin's).
        if let Some(open) = links
            .first()
            .and_then(|link| open_on_host(link, &forge::WebTarget::Tag(name.to_owned())))
        {
            entries.push(open);
            entries.push(SidebarMenuEntry::Separator);
        }
        entries.extend([
            item(&ui::t!("sidebar.menu.rename_tag"), IconName::Edit)
                .shortcut("F2")
                .action(SidebarAction::RenameTag(name.to_owned())),
            item(&ui::t!("sidebar.menu.delete_tag"), IconName::Trash)
                .danger()
                .shortcut("Del")
                .action(SidebarAction::DeleteTag(name.to_owned())),
        ]);
        return entries;
    }
    if let Some(index) = key.strip_prefix("stash:") {
        let index = index.parse::<usize>().ok();
        return vec![
            item(&ui::t!("sidebar.menu.apply_stash"), IconName::Check)
                .maybe_action(index.map(SidebarAction::ApplyStash)),
            item(&ui::t!("sidebar.menu.pop_stash"), IconName::Undo)
                .maybe_action(index.map(SidebarAction::PopStash)),
            item(&ui::t!("sidebar.menu.view_changes"), IconName::Eye)
                .maybe_action(index.map(SidebarAction::ViewStash)),
            SidebarMenuEntry::Separator,
            item(&ui::t!("sidebar.menu.drop_stash"), IconName::Trash)
                .danger()
                .shortcut("Del")
                .maybe_action(index.map(SidebarAction::DropStash)),
        ];
    }
    if let Some(name) = key.strip_prefix("remote:") {
        let multi_push = extras
            .and_then(|extras| extras.remote_targets.iter().find(|t| t.name == name))
            .is_some_and(remote_accounts::is_multi_push);
        let mut entries = vec![
            item(&ui::t!("sidebar.menu.fetch"), IconName::Fetch)
                .action(SidebarAction::FetchRemote(name.to_owned())),
            item(&ui::t!("sidebar.menu.edit_remote"), IconName::Edit)
                .action(SidebarAction::EditRemote(name.to_owned())),
            SidebarMenuEntry::Separator,
            if multi_push {
                item(&ui::t!("sidebar.menu.push_accounts"), IconName::User)
                    .action(SidebarAction::RemotePushAccounts(name.to_owned()))
            } else {
                item(&ui::t!("sidebar.menu.account"), IconName::User)
                    .action(SidebarAction::RemoteAccount(name.to_owned()))
            },
        ];
        // The repository page of the remote's own host.
        let remote_link = links.iter().find(|link| link.fetches(name));
        entries.extend(remote_link.and_then(|link| open_on_host(link, &forge::WebTarget::Repo)));
        entries.push(SidebarMenuEntry::Separator);
        entries.extend(
            [item(&ui::t!("sidebar.menu.remove_remote"), IconName::Trash)
                .danger()
                .shortcut("Del")
                .action(SidebarAction::RemoveRemote(name.to_owned()))],
        );
        return entries;
    }
    if let Some(path) = key.strip_prefix("wt:") {
        let locked = extras
            .and_then(|extras| {
                extras
                    .worktrees
                    .iter()
                    .find(|worktree| worktree.path.display().to_string() == path)
            })
            .is_some_and(|worktree| worktree.locked.is_some());
        return vec![
            item(&ui::t!("sidebar.menu.open_in_new_window"), IconName::Folder)
                .action(SidebarAction::OpenWorktree(path.to_owned())),
            item(&ui::t!("sidebar.menu.rename_worktree"), IconName::Edit)
                .shortcut("F2")
                .action(SidebarAction::RenameWorktree(path.to_owned())),
            item(&ui::t!("sidebar.menu.manage_worktrees"), IconName::Worktree)
                .action(SidebarAction::ShowWorktrees),
            item(&ui::t!("sidebar.menu.add_worktree"), IconName::Plus)
                .action(SidebarAction::AddWorktree),
            SidebarMenuEntry::Separator,
            item(
                &if locked {
                    ui::t!("sidebar.menu.unlock")
                } else {
                    ui::t!("sidebar.menu.lock")
                },
                IconName::Lock,
            )
            .action(if locked {
                SidebarAction::UnlockWorktree(path.to_owned())
            } else {
                SidebarAction::LockWorktree(path.to_owned())
            }),
            item(&ui::t!("sidebar.menu.remove_worktree"), IconName::Trash)
                .danger()
                .shortcut("Del")
                .action(SidebarAction::RemoveWorktree(path.to_owned())),
        ];
    }
    if let Some(path) = key.strip_prefix("sub:") {
        // A submodule that is not checked out has no folder with a `.git` to open.
        let initialised = extras
            .and_then(|extras| extras.submodules.iter().find(|sub| sub.path == path))
            .is_some_and(|sub| sub.state != SubmoduleState::Uninitialized);
        return vec![
            item(&ui::t!("sidebar.menu.update_submodule"), IconName::Fetch)
                .action(SidebarAction::UpdateSubmodule(path.to_owned())),
            item(&ui::t!("sidebar.menu.open_in_new_window"), IconName::Folder)
                .maybe_action(initialised.then(|| SidebarAction::OpenSubmodule(path.to_owned()))),
        ];
    }
    match key {
        "section:remotes" => vec![
            item(&ui::t!("sidebar.menu.add_remote"), IconName::Plus)
                .action(SidebarAction::AddRemote),
            SidebarMenuEntry::Separator,
            item(&ui::t!("sidebar.menu.fetch_all_remotes"), IconName::Fetch)
                .shortcut("Ctrl+Shift+F")
                .action(SidebarAction::FetchAll),
            item(
                &ui::t!("sidebar.menu.prune_stale_remote_branches"),
                IconName::Trash,
            )
            .action(SidebarAction::FetchPrune),
        ],
        "section:tags" => vec![
            item(&ui::t!("sidebar.menu.create_tag"), IconName::Plus)
                .action(SidebarAction::CreateTag),
            SidebarMenuEntry::Separator,
            item(
                &ui::t!("sidebar.menu.fetch_tags_from_origin"),
                IconName::Fetch,
            )
            .action(SidebarAction::FetchAll),
            item(
                &ui::t!("sidebar.menu.push_all_tags_to_origin"),
                IconName::Up,
            )
            .action(SidebarAction::PushTags),
        ],
        "section:worktrees" => vec![
            item(&ui::t!("sidebar.menu.manage_worktrees"), IconName::Worktree)
                .action(SidebarAction::ShowWorktrees),
            item(&ui::t!("sidebar.menu.add_worktree"), IconName::Plus)
                .action(SidebarAction::AddWorktree),
            SidebarMenuEntry::Separator,
            item(
                &ui::t!("sidebar.menu.prune_missing_worktrees"),
                IconName::Trash,
            )
            .action(SidebarAction::PruneWorktrees),
            item(&ui::t!("sidebar.menu.refresh_list"), IconName::Fetch)
                .action(SidebarAction::Refresh),
        ],
        _ => Vec::new(),
    }
}

/// The configured remote names, empty while the extras are unread.
fn remote_names(extras: Option<&SidebarExtras>) -> Vec<String> {
    extras
        .map(|e| e.remote_targets.iter().map(|t| t.name.clone()).collect())
        .unwrap_or_default()
}

/// The action a keyboard shortcut runs on a sidebar row: the enabled menu item
/// whose shortcut hint is `hint` (`Enter`, `F2` or `Del`), so the key and the
/// menu can never disagree. `None` when the row's menu has no such item or it
/// is disabled (e.g. Checkout / Delete on the current branch).
pub fn shortcut_action(
    key: &str,
    hint: &str,
    head: Option<&Head>,
    extras: Option<&SidebarExtras>,
    refs: Option<&[Ref]>,
    operation: Operation,
) -> Option<SidebarAction> {
    sidebar_menu(key, head, extras, refs, operation)
        .into_iter()
        .find_map(|entry| match entry {
            SidebarMenuEntry::Item(item)
                if item.enabled() && item.shortcut.as_deref() == Some(hint) =>
            {
                Some(item.action)
            }
            _ => None,
        })
}

/// A disabled menu item, for the compact builders above.
fn item(label: &str, icon: IconName) -> SidebarMenuEntry {
    SidebarMenuEntry::Item(SidebarMenuItem::new(label, icon))
}

/// Adds "Create pull request…" (GitLab: "Create merge request…") to the menu
/// of the local branch `branch`: right after "Open on <Service>" when the menu
/// has one, else in the group above "Copy branch name".
pub fn with_create_pull_request(
    entries: &mut Vec<SidebarMenuEntry>,
    branch: &str,
    kind: forge::ServiceKind,
) {
    let label = match kind {
        forge::ServiceKind::GitLab => ui::t!("sidebar.menu.create_merge_request"),
        _ => ui::t!("sidebar.menu.create_pull_request"),
    };
    let create =
        item(&label, IconName::Pr).action(SidebarAction::CreatePullRequest(branch.to_owned()));
    let open = entries.iter().position(|entry| {
        matches!(
            entry,
            SidebarMenuEntry::Item(SidebarMenuItem {
                action: SidebarAction::OpenUrl { .. },
                ..
            })
        )
    });
    match open {
        Some(index) => entries.insert(index + 1, create),
        // `…, Separator, Copy branch name`: the item joins a group of its own.
        None => {
            let at = entries.len().saturating_sub(1);
            entries.insert(at, SidebarMenuEntry::Separator);
            entries.insert(at, create);
        }
    }
}
