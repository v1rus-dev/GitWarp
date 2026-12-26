//! The sidebar's rows: the tree built from the repository's data.
//!
//! [`sidebar_tree`](crate::sidebar_tree) is another thing: the cached view that
//! draws these rows.

use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;
use std::path::Path;

use forge::ServiceKind;
use git_core::{Head, Ref, RefKind, Stash, Submodule, SubmoduleState, Worktree};
use gpui::SharedString;
use ui::{IconName, TreeNodeData};

use super::{Expansion, Section, SidebarExtras, MAX_DIRECT_CHILDREN};
use crate::remote_accounts::{self, RemoteDisplay};

/// Builds the visible sidebar rows.
///
/// `refs` is `None` while they load or after a failure: then the ref-based
/// sections show only their headers, without counts. `extras` is the same for
/// the lists of its own: while it is `None` the remotes section counts the
/// distinct prefixes of the remote refs, and the three later sections have no
/// count.
///
/// `filter` is matched trimmed and case-insensitively. With a filter only the
/// leaves that match (and the folders and remotes above them) are built, each
/// section's count becomes its number of matches, and a section without one
/// disappears; an empty result means "no matches at all".
#[cfg(test)]
pub(super) fn sidebar_nodes(
    refs: Option<&[Ref]>,
    head: Option<&Head>,
    extras: Option<&SidebarExtras>,
    expansion: &Expansion,
    filter: &str,
    selected: Option<&str>,
) -> Vec<TreeNodeData> {
    sidebar_nodes_with(
        refs,
        head,
        extras,
        &RemoteDisplays::new(),
        expansion,
        filter,
        selected,
    )
}

/// The icon of a remote row: the GitHub mark, a bordered monogram for the
/// other services, the generic cloud when the service is unknown.
fn service_icon(node: TreeNodeData, service: Option<ServiceKind>) -> TreeNodeData {
    match service {
        Some(ServiceKind::GitHub) => node.icon(IconName::Github),
        Some(kind) => node
            .icon(IconName::Cloud)
            .badge(crate::accounts::monogram(kind)),
        None => node.icon(IconName::Cloud),
    }
}

/// What the sidebar shows per remote, by remote name; see
/// [`remote_accounts::display`].
pub type RemoteDisplays = HashMap<String, RemoteDisplay>;

/// [`sidebar_nodes`] with the account chips, "Add account" rows and push URL
/// rows of the remotes in `remotes`.
pub fn sidebar_nodes_with(
    refs: Option<&[Ref]>,
    head: Option<&Head>,
    extras: Option<&SidebarExtras>,
    remotes: &RemoteDisplays,
    expansion: &Expansion,
    filter: &str,
    selected: Option<&str>,
) -> Vec<TreeNodeData> {
    let filter = filter.trim().to_lowercase();
    let filter = (!filter.is_empty()).then_some(filter.as_str());
    Builder {
        refs,
        head,
        extras,
        remotes,
        expansion,
        filter,
        selected,
    }
    .build()
}

struct Builder<'a> {
    refs: Option<&'a [Ref]>,
    head: Option<&'a Head>,
    extras: Option<&'a SidebarExtras>,
    remotes: &'a RemoteDisplays,
    expansion: &'a Expansion,
    /// Lowercased, trimmed and non-empty; `None` when not filtering.
    filter: Option<&'a str>,
    selected: Option<&'a str>,
}

/// One branch name split on `/`, the shape the local tree is grouped by.
struct BranchEntry<'a> {
    segments: Vec<&'a str>,
    reference: &'a Ref,
}

impl<'a> BranchEntry<'a> {
    fn new(reference: &'a Ref) -> Self {
        Self {
            segments: reference.name.split('/').collect(),
            reference,
        }
    }

    /// The same branch one folder level down.
    fn nested(&self) -> Self {
        Self {
            segments: self.segments[1..].to_vec(),
            reference: self.reference,
        }
    }
}

/// What one level of the local tree contributed.
struct Level {
    /// The rows of this level and their descendants.
    nodes: Vec<TreeNodeData>,
    /// Leaves built at this level and below (the filter's match count).
    leaves: usize,
}

impl Builder<'_> {
    fn build(&self) -> Vec<TreeNodeData> {
        let mut nodes = Vec::new();
        self.local_section(&mut nodes);
        self.remotes_section(&mut nodes);
        self.tags_section(&mut nodes);
        self.stashes_section(&mut nodes);
        self.worktrees_section(&mut nodes);
        self.submodules_section(&mut nodes);
        nodes
    }

    /// Whether `key` renders expanded: the filter forces everything open.
    fn expanded(&self, key: &str, default: bool) -> bool {
        self.filter.is_some() || self.expansion.effective(key, default)
    }

    fn filtering(&self) -> bool {
        self.filter.is_some()
    }

    /// A section header; the caller decided its expansion and count.
    fn section_node(
        &self,
        section: Section,
        label: &str,
        count: Option<usize>,
        expanded: bool,
    ) -> TreeNodeData {
        let mut node = TreeNodeData::section(label.to_owned())
            .key(section.key())
            .has_children(true)
            .expanded(expanded);
        if let Some(count) = count {
            node = node.count(count.to_string());
        }
        node
    }

    fn is_head(&self, name: &str) -> bool {
        matches!(self.head, Some(Head::Branch { name: head, .. }) if head == name)
    }

    // ---- Local branches ------------------------------------------------

    fn local_section(&self, nodes: &mut Vec<TreeNodeData>) {
        let refs = self.refs.unwrap_or(&[]);
        let locals: Vec<&Ref> = refs
            .iter()
            .filter(|r| r.kind == RefKind::LocalBranch)
            .collect();
        let entries: Vec<BranchEntry> = locals.iter().map(|r| BranchEntry::new(r)).collect();
        let direct = local_direct_children(&entries);

        if self.filtering() {
            let level = self.local_level(1, &entries, "");
            if level.leaves > 0 {
                nodes.push(self.section_node(
                    Section::Local,
                    &ui::t!("sidebar.section.local"),
                    Some(level.leaves),
                    true,
                ));
                nodes.extend(level.nodes);
            }
            return;
        }

        let expanded = self.expanded(Section::Local.key(), direct <= MAX_DIRECT_CHILDREN);
        let count = self.refs.is_some().then_some(locals.len());
        nodes.push(self.section_node(
            Section::Local,
            &ui::t!("sidebar.section.local"),
            count,
            expanded,
        ));
        // Children of a collapsed section are not built at all.
        if expanded {
            nodes.extend(self.local_level(1, &entries, "").nodes);
        }
    }

    fn local_level(&self, level: usize, entries: &[BranchEntry<'_>], parent: &str) -> Level {
        let mut leaf_entries: Vec<&BranchEntry<'_>> = Vec::new();
        let mut folders: Vec<(String, Vec<BranchEntry<'_>>)> = Vec::new();
        for entry in entries {
            if entry.segments.len() <= 1 {
                leaf_entries.push(entry);
            } else {
                let name = entry.segments[0].to_owned();
                match folders.iter_mut().find(|(candidate, _)| candidate == &name) {
                    Some((_, children)) => children.push(entry.nested()),
                    None => folders.push((name, vec![entry.nested()])),
                }
            }
        }
        // Leaves first, then folders; each group case-insensitively sorted.
        leaf_entries.sort_by_cached_key(|entry| leaf_segment(entry).to_lowercase());
        folders.sort_by_cached_key(|(name, _)| name.to_lowercase());

        let mut out = Vec::new();
        let mut leaves = 0;

        for entry in leaf_entries {
            if !self.matches(&entry.reference.name) {
                continue;
            }
            out.push(self.local_leaf(level, entry.reference));
            leaves += 1;
        }

        for (name, children) in folders {
            let prefix = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            let key = format!("folder:{prefix}");
            let selected = self.selected == Some(key.as_str());
            if self.filtering() {
                // A folder exists only as the ancestor of a shown leaf.
                let child = self.local_level(level + 1, &children, &prefix);
                if child.leaves == 0 {
                    continue;
                }
                out.push(
                    TreeNodeData::new(name)
                        .key(key)
                        .level(level)
                        .icon(IconName::Folder)
                        .has_children(true)
                        .expanded(true)
                        .selected(selected),
                );
                out.extend(child.nodes);
                leaves += child.leaves;
                continue;
            }
            let expanded = self.expanded(&key, true);
            out.push(
                TreeNodeData::new(name)
                    .key(key)
                    .level(level)
                    .icon(IconName::Folder)
                    .has_children(true)
                    .expanded(expanded)
                    .selected(selected),
            );
            if expanded {
                out.extend(self.local_level(level + 1, &children, &prefix).nodes);
            }
        }

        Level { nodes: out, leaves }
    }

    fn local_leaf(&self, level: usize, reference: &Ref) -> TreeNodeData {
        let key = format!("local:{}", reference.name);
        let selected = self.selected == Some(key.as_str());
        let label = reference.name.rsplit('/').next().unwrap_or("");
        let mut node = TreeNodeData::new(label.to_owned())
            .key(key)
            .level(level)
            .icon(IconName::Branch)
            .selected(selected);
        if self.is_head(&reference.name) {
            node = node.current();
        }
        tracking(node, reference)
    }

    // ---- Remotes -------------------------------------------------------

    fn remotes_section(&self, nodes: &mut Vec<TreeNodeData>) {
        let refs = self.refs.unwrap_or(&[]);
        // The configured remotes once they load; before that, the distinct
        // prefixes of the remote refs.
        let names: Vec<String> = match self.extras {
            Some(extras) => extras.remotes.clone(),
            None => distinct_prefixes(refs),
        };
        let count = self.refs.is_some().then_some(names.len());

        let mut built = Vec::new();
        let mut matches = 0;
        for name in &names {
            let branches = || {
                refs.iter()
                    .filter(|r| r.kind == RefKind::RemoteBranch)
                    .filter_map(|r| {
                        let label = r.name.strip_prefix(name.as_str())?.strip_prefix('/')?;
                        // `<remote>/HEAD` is a symbolic duplicate, not a branch.
                        (!label.is_empty() && label != "HEAD").then_some((label, r))
                    })
            };
            let key = format!("remote:{name}");

            if self.filtering() {
                let mut children = Vec::new();
                for (label, reference) in sorted_by_label(branches()) {
                    if self.matches_remote(name, label) {
                        children.push(self.remote_branch(reference, label));
                    }
                }
                if children.is_empty() {
                    continue;
                }
                matches += children.len();
                built.push(self.remote_node(name, &key, true));
                built.extend(children);
                continue;
            }

            // A collapsed remote only needs the count, for its default state.
            let expanded = self.expanded(&key, branches().count() <= MAX_DIRECT_CHILDREN);
            // A remote with no branches is still shown, just empty.
            built.push(self.remote_node(name, &key, expanded));
            if expanded {
                built.extend(self.remote_account_rows(name));
                for (label, reference) in sorted_by_label(branches()) {
                    built.push(self.remote_branch(reference, label));
                }
            }
        }

        if self.filtering() {
            if matches > 0 {
                nodes.push(self.section_node(
                    Section::Remotes,
                    &ui::t!("sidebar.section.remotes"),
                    Some(matches),
                    true,
                ));
                nodes.extend(built);
            }
            return;
        }
        let expanded = self.expanded(Section::Remotes.key(), names.len() <= MAX_DIRECT_CHILDREN);
        nodes.push(self.section_node(
            Section::Remotes,
            &ui::t!("sidebar.section.remotes"),
            count,
            expanded,
        ));
        if expanded {
            nodes.extend(built);
        }
    }

    fn remote_node(&self, name: &str, key: &str, expanded: bool) -> TreeNodeData {
        let display = self.remotes.get(name);
        let node = TreeNodeData::new(name.to_owned())
            .key(key.to_owned())
            .level(1)
            .has_children(true)
            .expanded(expanded)
            .selected(self.selected == Some(key));
        let mut node = service_icon(node, display.and_then(|d| d.service));
        if let Some(chip) = display.and_then(|d| d.chip.as_ref()) {
            node = node.chip(
                chip.text.clone(),
                chip.warn,
                Some(chip.tooltip.clone().into()),
            );
        }
        if let Some(tooltip) = display.and_then(|d| d.tooltip.as_ref()) {
            node = node.tooltip(tooltip.clone());
        }
        node
    }

    /// The rows between a remote and its branches: "Add account for <host>",
    /// or the `fetch →` and `push →` rows of a multi-push remote.
    fn remote_account_rows(&self, name: &str) -> Vec<TreeNodeData> {
        let Some(display) = self.remotes.get(name) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        if let Some(add) = &display.add_account {
            let key = format!("addacc:{name}");
            rows.push(
                TreeNodeData::new(add.label.clone())
                    .key(key.clone())
                    .level(2)
                    .icon(IconName::Plus)
                    .accent()
                    .tooltip(add.tooltip.clone())
                    .selected(self.selected == Some(key.as_str())),
            );
        }
        let account_row = |key: String, row: &remote_accounts::PushRow| {
            let node = TreeNodeData::new(row.label.clone())
                .key(key.clone())
                .level(2)
                .selected(self.selected == Some(key.as_str()));
            let mut node = service_icon(node, row.service);
            if let Some(chip) = &row.chip {
                node = node.chip(
                    chip.text.clone(),
                    chip.warn,
                    Some(chip.tooltip.clone().into()),
                );
            }
            node
        };
        if let Some(fetch) = &display.fetch {
            rows.push(account_row(format!("fetchurl:{name}"), fetch));
        }
        for (index, push) in display.pushes.iter().enumerate() {
            rows.push(account_row(format!("pushurl:{name}:{index}"), push));
        }
        rows
    }

    fn remote_branch(&self, reference: &Ref, label: &str) -> TreeNodeData {
        let key = format!("rbranch:{}", reference.name);
        TreeNodeData::new(label.to_owned())
            .key(key.clone())
            .level(2)
            .icon(IconName::Branch)
            .selected(self.selected == Some(key.as_str()))
    }

    // ---- Tags ----------------------------------------------------------

    fn tags_section(&self, nodes: &mut Vec<TreeNodeData>) {
        let refs = self.refs.unwrap_or(&[]);
        let tags: Vec<&Ref> = refs.iter().filter(|r| r.kind == RefKind::Tag).collect();

        if self.filtering() {
            let mut matched: Vec<&Ref> = tags
                .into_iter()
                .filter(|reference| self.matches(&reference.name))
                .collect();
            matched.sort_by_cached_key(|reference| Reverse(natural_key(&reference.name)));
            if !matched.is_empty() {
                let count = matched.len();
                nodes.push(self.section_node(
                    Section::Tags,
                    &ui::t!("sidebar.section.tags"),
                    Some(count),
                    true,
                ));
                nodes.extend(
                    matched
                        .into_iter()
                        .map(|reference| self.tag_node(reference)),
                );
            }
            return;
        }

        let expanded = self.expanded(Section::Tags.key(), tags.len() <= MAX_DIRECT_CHILDREN);
        let count = self.refs.is_some().then_some(tags.len());
        nodes.push(self.section_node(
            Section::Tags,
            &ui::t!("sidebar.section.tags"),
            count,
            expanded,
        ));
        // Children of a collapsed section are not built, and the sort only
        // runs when they are needed.
        if expanded {
            let mut tags = tags;
            // Newest version first; the version runs compare numerically.
            tags.sort_by_cached_key(|reference| Reverse(natural_key(&reference.name)));
            nodes.extend(tags.into_iter().map(|reference| self.tag_node(reference)));
        }
    }

    fn tag_node(&self, reference: &Ref) -> TreeNodeData {
        let key = format!("tag:{}", reference.name);
        TreeNodeData::new(reference.name.clone())
            .key(key.clone())
            .level(1)
            .icon(IconName::Tag)
            .selected(self.selected == Some(key.as_str()))
    }

    // ---- Stashes -------------------------------------------------------

    fn stashes_section(&self, nodes: &mut Vec<TreeNodeData>) {
        let stashes: &[Stash] = self.extras.map(|e| e.stashes.as_slice()).unwrap_or(&[]);

        if self.filtering() {
            let mut matched: Vec<(&Stash, String)> = stashes
                .iter()
                .map(|stash| (stash, stash_label(&stash.message)))
                .filter(|(stash, label)| {
                    self.matches(label) || self.matches(&format!("stash@{{{}}}", stash.index))
                })
                .collect();
            matched.sort_by_key(|(stash, _)| stash.index);
            if !matched.is_empty() {
                let count = matched.len();
                nodes.push(self.section_node(
                    Section::Stashes,
                    &ui::t!("sidebar.section.stashes"),
                    Some(count),
                    true,
                ));
                nodes.extend(
                    matched
                        .into_iter()
                        .map(|(stash, label)| self.stash_node(stash, label)),
                );
            }
            return;
        }

        let expanded = self.expanded(Section::Stashes.key(), stashes.len() <= MAX_DIRECT_CHILDREN);
        let count = self.extras.map(|_| stashes.len());
        nodes.push(self.section_node(
            Section::Stashes,
            &ui::t!("sidebar.section.stashes"),
            count,
            expanded,
        ));
        if expanded {
            let mut sorted: Vec<&Stash> = stashes.iter().collect();
            sorted.sort_by_key(|stash| stash.index);
            nodes.extend(
                sorted
                    .into_iter()
                    .map(|stash| self.stash_node(stash, stash_label(&stash.message))),
            );
        }
    }

    fn stash_node(&self, stash: &Stash, label: String) -> TreeNodeData {
        let key = format!("stash:{}", stash.index);
        TreeNodeData::new(label)
            .key(key.clone())
            .level(1)
            .icon(IconName::Stash)
            .selected(self.selected == Some(key.as_str()))
    }

    // ---- Worktrees -----------------------------------------------------

    fn worktrees_section(&self, nodes: &mut Vec<TreeNodeData>) {
        let worktrees: &[Worktree] = self.extras.map(|e| e.worktrees.as_slice()).unwrap_or(&[]);

        if self.filtering() {
            let matched: Vec<&Worktree> = worktrees
                .iter()
                .filter(|worktree| {
                    self.matches(&path_label(&worktree.path))
                        || self.matches(&worktree.path.display().to_string())
                })
                .collect();
            if !matched.is_empty() {
                let count = matched.len();
                nodes.push(self.section_node(
                    Section::Worktrees,
                    &ui::t!("sidebar.section.worktrees"),
                    Some(count),
                    true,
                ));
                nodes.extend(
                    matched
                        .into_iter()
                        .map(|worktree| self.worktree_node(worktree)),
                );
            }
            return;
        }

        let expanded = self.expanded(
            Section::Worktrees.key(),
            worktrees.len() <= MAX_DIRECT_CHILDREN,
        );
        let count = self.extras.map(|_| worktrees.len());
        nodes.push(self.section_node(
            Section::Worktrees,
            &ui::t!("sidebar.section.worktrees"),
            count,
            expanded,
        ));
        if expanded {
            nodes.extend(
                worktrees
                    .iter()
                    .map(|worktree| self.worktree_node(worktree)),
            );
        }
    }

    fn worktree_node(&self, worktree: &Worktree) -> TreeNodeData {
        let label = path_label(&worktree.path);
        let path = worktree.path.display().to_string();
        let key = format!("wt:{path}");
        let mut node = TreeNodeData::new(label)
            .key(key.clone())
            .level(1)
            .icon(IconName::Worktree)
            .selected(self.selected == Some(key.as_str()));
        if worktree.current {
            node = node.current();
        }
        if let Some(state) = worktree_state(worktree) {
            node = node.state(state);
        }
        node
    }

    // ---- Submodules ----------------------------------------------------

    fn submodules_section(&self, nodes: &mut Vec<TreeNodeData>) {
        let submodules: &[Submodule] = self.extras.map(|e| e.submodules.as_slice()).unwrap_or(&[]);

        if self.filtering() {
            let matched: Vec<&Submodule> = submodules
                .iter()
                .filter(|submodule| self.matches(&submodule.path))
                .collect();
            if !matched.is_empty() {
                let count = matched.len();
                nodes.push(self.section_node(
                    Section::Submodules,
                    &ui::t!("sidebar.section.submodules"),
                    Some(count),
                    true,
                ));
                nodes.extend(
                    matched
                        .into_iter()
                        .map(|submodule| self.submodule_node(submodule)),
                );
            }
            return;
        }

        let expanded = self.expanded(
            Section::Submodules.key(),
            submodules.len() <= MAX_DIRECT_CHILDREN,
        );
        let count = self.extras.map(|_| submodules.len());
        nodes.push(self.section_node(
            Section::Submodules,
            &ui::t!("sidebar.section.submodules"),
            count,
            expanded,
        ));
        if expanded {
            nodes.extend(
                submodules
                    .iter()
                    .map(|submodule| self.submodule_node(submodule)),
            );
        }
    }

    fn submodule_node(&self, submodule: &Submodule) -> TreeNodeData {
        let key = format!("sub:{}", submodule.path);
        let mut node = TreeNodeData::new(submodule.path.clone())
            .key(key.clone())
            .level(1)
            .icon(IconName::Box)
            .selected(self.selected == Some(key.as_str()));
        if let Some(state) = submodule_state(submodule.state) {
            node = node.state(state);
        }
        node
    }

    // ---- Matching ------------------------------------------------------

    /// Case-insensitive substring match; everything matches without a filter.
    fn matches(&self, text: &str) -> bool {
        match self.filter {
            None => true,
            Some(filter) => text.to_lowercase().contains(filter),
        }
    }

    fn matches_remote(&self, remote: &str, branch: &str) -> bool {
        match self.filter {
            None => true,
            Some(filter) => {
                branch.to_lowercase().contains(filter)
                    || format!("{remote}/{branch}").to_lowercase().contains(filter)
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Remote branches collected and sorted on this thread.
    pub(super) static SORTED_REMOTE_BRANCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A remote's branches as `(label, ref)`, case-insensitively sorted by label.
fn sorted_by_label<'a>(
    branches: impl Iterator<Item = (&'a str, &'a Ref)>,
) -> Vec<(&'a str, &'a Ref)> {
    let mut branches: Vec<_> = branches.collect();
    branches.sort_by_cached_key(|(label, _)| label.to_lowercase());
    #[cfg(test)]
    SORTED_REMOTE_BRANCHES.with(|sorted| sorted.set(sorted.get() + branches.len()));
    branches
}

/// The label of the branch entry at its own level.
fn leaf_segment<'a>(entry: &BranchEntry<'a>) -> &'a str {
    entry.segments.last().copied().unwrap_or("")
}

/// The number of rows directly under the local-branches header: root leaves
/// plus the root folders.
fn local_direct_children(entries: &[BranchEntry<'_>]) -> usize {
    let mut leaves = 0;
    let mut folders: Vec<&str> = Vec::new();
    for entry in entries {
        if entry.segments.len() <= 1 {
            leaves += 1;
        } else if !folders.contains(&entry.segments[0]) {
            folders.push(entry.segments[0]);
        }
    }
    leaves + folders.len()
}

/// The distinct `<remote>` prefixes of the remote refs, in their order.
fn distinct_prefixes(refs: &[Ref]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for reference in refs.iter().filter(|r| r.kind == RefKind::RemoteBranch) {
        let Some((prefix, _)) = reference.name.split_once('/') else {
            continue;
        };
        if !names.iter().any(|name| name == prefix) {
            names.push(prefix.to_owned());
        }
    }
    names
}

/// The ahead/behind arrows, or `gone` when the upstream disappeared.
fn tracking(node: TreeNodeData, reference: &Ref) -> TreeNodeData {
    if reference.upstream_gone {
        return node.state(ui::t!("sidebar.state.gone"));
    }
    let mut node = node;
    if reference.ahead > 0 {
        node = node.ahead(reference.ahead);
    }
    if reference.behind > 0 {
        node = node.behind(reference.behind);
    }
    node
}

/// The message a stash row shows:
/// `WIP on <branch>: <sha> <subject>` → `WIP on <branch>`,
/// `On <branch>: <message>` → `<message>`, anything else unchanged.
fn stash_label(message: &str) -> String {
    if let Some(rest) = message.strip_prefix("WIP on ") {
        return match rest.split_once(':') {
            Some((branch, _)) => ui::t!("sidebar.stash.wip_on", branch = branch).to_string(),
            None => message.to_owned(),
        };
    }
    if let Some(rest) = message.strip_prefix("On ") {
        if let Some((_, text)) = rest.split_once(':') {
            return text.trim_start().to_owned();
        }
    }
    message.to_owned()
}

fn worktree_state(worktree: &Worktree) -> Option<String> {
    if worktree.prunable {
        Some(ui::t!("sidebar.state.missing").to_string())
    } else if worktree.locked.is_some() {
        Some(ui::t!("sidebar.state.locked").to_string())
    } else if worktree.bare {
        Some(ui::t!("sidebar.state.bare").to_string())
    } else if worktree.detached {
        Some(ui::t!("sidebar.state.detached").to_string())
    } else {
        worktree.branch.clone()
    }
}

fn submodule_state(state: SubmoduleState) -> Option<SharedString> {
    match state {
        SubmoduleState::Modified => Some(ui::t!("sidebar.state.modified")),
        SubmoduleState::Uninitialized => Some(ui::t!("sidebar.state.not_initialized")),
        SubmoduleState::Conflict => Some(ui::t!("sidebar.state.conflict")),
        SubmoduleState::Clean => None,
    }
}

/// The last path component, or the whole path when there is none.
fn path_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// One natural-sort run of a tag name, precomputed once per tag so
/// `sort_by_cached_key` never allocates while comparing.
#[derive(Debug, PartialEq, Eq)]
enum TagRun {
    /// A digit run: the value without leading zeros, and the lowercased text
    /// for the mixed digit/text comparison.
    Num { value: String, text: String },
    /// A non-digit run, lowercased.
    Text(String),
}

impl TagRun {
    fn text(&self) -> &str {
        match self {
            TagRun::Num { text, .. } | TagRun::Text(text) => text,
        }
    }
}

impl Ord for TagRun {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (TagRun::Num { value: a, .. }, TagRun::Num { value: b, .. }) => {
                // More digits is a larger number; equal lengths compare
                // lexicographically.
                a.len().cmp(&b.len()).then_with(|| a.cmp(b))
            }
            // Every other pair compares as lowercased text, exactly like the
            // old per-comparison comparison.
            _ => self.text().cmp(other.text()),
        }
    }
}

impl PartialOrd for TagRun {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The cached sort key of a tag name: alternating digit and non-digit runs.
fn natural_key(name: &str) -> Vec<TagRun> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut previous: Option<bool> = None;
    for (index, ch) in name.char_indices() {
        let digit = ch.is_ascii_digit();
        if let Some(previous) = previous {
            if previous != digit {
                out.push(TagRun::new(&name[start..index]));
                start = index;
            }
        }
        previous = Some(digit);
    }
    if start < name.len() {
        out.push(TagRun::new(&name[start..]));
    }
    out
}

impl TagRun {
    fn new(text: &str) -> Self {
        let lower = text.to_lowercase();
        if text.bytes().all(|byte| byte.is_ascii_digit()) {
            TagRun::Num {
                value: text.trim_start_matches('0').to_owned(),
                text: lower,
            }
        } else {
            TagRun::Text(lower)
        }
    }
}
