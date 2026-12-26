//! The sidebar model: the six sections, their expansion state, the filter and
//! the tree rows built from the repository's data.
//!
//! [`sidebar_nodes_with`] is a pure function of the loaded data, the expansion
//! overrides and the filter. [`RepositoryView`](crate::repo_view::RepositoryView)
//! only calls it while rendering; git never runs here.
//!
//! [`sidebar_tree`](crate::sidebar_tree) is another thing: the cached view that
//! draws these rows.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use git_core::{Git, Oid, Ref, RefKind, Repo, Stash, Submodule, Worktree};
use gpui::SharedString;

pub use crate::menu_model::SidebarAction;
pub use crate::menu_model::SidebarMenuItem;
pub(crate) use crate::menu_model::{
    can_merge, can_push_tag, head_label, is_current, open_item, SidebarActionHandler,
};
use crate::remote_accounts::RemoteTargets;

mod menu;
mod tree;
mod worktree_panel;

pub use menu::{
    shortcut_action, sidebar_menu_with_links, with_create_pull_request, SidebarMenuEntry,
};
pub use tree::{sidebar_nodes_with, RemoteDisplays};
pub use worktree_panel::{
    worktree_menu, worktree_panel_rows, PanelEvent, PanelState, WorktreeAction, WorktreePanel,
};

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

#[cfg(test)]
mod tests;
