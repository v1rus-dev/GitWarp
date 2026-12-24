use std::collections::HashSet;
use std::path::PathBuf;

use forge::ServiceKind;
use git_core::{Head, Oid, Operation, SubmoduleState};
use ui::{IconName, TreeNodeData, TreeNodeTrailing};

use super::menu::sidebar_menu;
use super::tree::{sidebar_nodes, SORTED_REMOTE_BRANCHES};
use super::*;
use crate::remote_accounts::{self, RemoteDisplay};
use crate::web_links;
use crate::worktrees_model::WorktreeEntry;

fn reference(kind: RefKind, name: &str) -> Ref {
    Ref {
        full_name: format!("refs/{name}"),
        name: name.to_owned(),
        kind,
        target: Oid::from_hex(&"1".repeat(40)).unwrap(),
        upstream: None,
        ahead: 0,
        behind: 0,
        upstream_gone: false,
    }
}

fn oid() -> Oid {
    Oid::from_hex(&"2".repeat(40)).unwrap()
}

fn build_nodes(
    refs: &[Ref],
    extras: Option<&SidebarExtras>,
    head: Option<&Head>,
    expansion: &Expansion,
    filter: &str,
) -> Vec<TreeNodeData> {
    sidebar_nodes(Some(refs), head, extras, expansion, filter, None)
}

fn keys(nodes: &[TreeNodeData]) -> Vec<&str> {
    nodes.iter().map(|node| node.key.as_ref()).collect()
}

fn labels(nodes: &[TreeNodeData]) -> Vec<&str> {
    nodes.iter().map(|node| node.label.as_ref()).collect()
}

fn find<'a>(nodes: &'a [TreeNodeData], key: &str) -> Option<&'a TreeNodeData> {
    nodes.iter().find(|node| node.key == key)
}

fn local(name: &str) -> Ref {
    reference(RefKind::LocalBranch, name)
}

#[test]
fn folders_group_branches_in_order() {
    let refs = [
        local("main"),
        local("feat/a"),
        local("feat/b"),
        local("fix/c"),
        local("feat/ui/d"),
    ];
    let nodes = build_nodes(&refs, None, None, &Expansion::default(), "");
    assert_eq!(
        labels(&nodes),
        vec![
            "Local branches",
            "main",
            "feat",
            "a",
            "b",
            "ui",
            "d",
            "fix",
            "c",
            "Remotes",
            "Tags",
            "Stashes",
            "Worktrees",
            "Submodules",
        ]
    );
    let levels: Vec<usize> = nodes.iter().map(|node| node.level).collect();
    assert_eq!(levels, vec![0, 1, 1, 2, 2, 2, 3, 1, 2, 0, 0, 0, 0, 0]);
    assert_eq!(
        find(&nodes, "folder:feat").unwrap().icon,
        Some(IconName::Folder)
    );
    assert_eq!(find(&nodes, "folder:feat/ui").unwrap().label, "ui");
    assert_eq!(find(&nodes, "local:feat/ui/d").unwrap().label, "d");
    // Every key is unique.
    let unique: HashSet<&str> = keys(&nodes).into_iter().collect();
    assert_eq!(unique.len(), nodes.len());
}

#[test]
fn remotes_are_flat_and_skip_head() {
    let refs = [
        reference(RefKind::RemoteBranch, "origin/main"),
        reference(RefKind::RemoteBranch, "origin/feat/idle-lanes"),
        reference(RefKind::RemoteBranch, "origin/HEAD"),
        reference(RefKind::LocalBranch, "main"),
    ];
    let extras = SidebarExtras {
        remotes: vec!["origin".to_owned(), "empty".to_owned()],
        ..Default::default()
    };
    let nodes = build_nodes(&refs, Some(&extras), None, &Expansion::default(), "");
    let section = find(&nodes, "section:remotes").unwrap();
    assert_eq!(section.trailing, Some(TreeNodeTrailing::Count("2".into())));
    // Remote order is the configured order; a remote with no branches is
    // still shown.
    assert_eq!(
        find(&nodes, "remote:origin").unwrap().icon,
        Some(IconName::Cloud)
    );
    assert!(find(&nodes, "remote:empty").unwrap().has_children);
    assert!(find(&nodes, "remote:empty").unwrap().expanded);
    // Branches are flat under their remote, sorted by label, and the
    // symbolic HEAD is gone.
    let branch_labels: Vec<&str> = nodes
        .iter()
        .filter(|node| node.key.starts_with("rbranch:"))
        .map(|node| node.label.as_ref())
        .collect();
    assert_eq!(branch_labels, vec!["feat/idle-lanes", "main"]);
    assert!(find(&nodes, "rbranch:origin/feat/idle-lanes").is_some());
    assert!(nodes.iter().all(|node| node.label != "HEAD"));
    // Without the extras, the count comes from the ref prefixes.
    let nodes = build_nodes(&refs, None, None, &Expansion::default(), "");
    assert_eq!(
        find(&nodes, "section:remotes").unwrap().trailing,
        Some(TreeNodeTrailing::Count("1".into()))
    );
}

#[test]
fn a_collapsed_remote_neither_collects_nor_sorts_its_branches() {
    let refs = [
        reference(RefKind::RemoteBranch, "origin/b"),
        reference(RefKind::RemoteBranch, "origin/A"),
        reference(RefKind::RemoteBranch, "origin/a"),
        reference(RefKind::RemoteBranch, "origin/HEAD"),
    ];
    let extras = SidebarExtras {
        remotes: vec!["origin".to_owned()],
        ..Default::default()
    };
    let mut expansion = Expansion::default();
    let sorted = || SORTED_REMOTE_BRANCHES.with(std::cell::Cell::get);

    let before = sorted();
    let open = build_nodes(&refs, Some(&extras), None, &expansion, "");
    assert_eq!(sorted() - before, 3);
    // Ties keep the ref order.
    let branches: Vec<&str> = open
        .iter()
        .filter(|node| node.key.starts_with("rbranch:"))
        .map(|node| node.label.as_ref())
        .collect();
    assert_eq!(branches, vec!["A", "a", "b"]);

    expansion.toggle("remote:origin", true);
    let before = sorted();
    let closed = build_nodes(&refs, Some(&extras), None, &expansion, "");
    assert_eq!(sorted(), before);
    assert!(!find(&closed, "remote:origin").unwrap().expanded);
    assert!(closed.iter().all(|node| !node.key.starts_with("rbranch:")));
    assert_eq!(
        find(&closed, "section:remotes").unwrap().trailing,
        find(&open, "section:remotes").unwrap().trailing
    );
}

#[test]
fn tags_sort_newest_version_first() {
    let refs = [
        reference(RefKind::Tag, "v0.2.0"),
        reference(RefKind::Tag, "v0.10.0"),
        reference(RefKind::Tag, "v0.9.1"),
        reference(RefKind::Tag, "release"),
    ];
    let nodes = build_nodes(&refs, None, None, &Expansion::default(), "");
    let tag_labels: Vec<&str> = nodes
        .iter()
        .filter(|node| node.key.starts_with("tag:"))
        .map(|node| node.label.as_ref())
        .collect();
    assert_eq!(tag_labels, vec!["v0.10.0", "v0.9.1", "v0.2.0", "release"]);
}

#[test]
fn stash_labels_follow_the_three_message_shapes() {
    let extras = SidebarExtras {
        stashes: vec![
            Stash {
                index: 0,
                oid: oid(),
                message: "WIP on main: 1a2b3c4 fix the thing".to_owned(),
            },
            Stash {
                index: 1,
                oid: oid(),
                message: "On feat/x: a deliberate message".to_owned(),
            },
            Stash {
                index: 2,
                oid: oid(),
                message: "something else".to_owned(),
            },
        ],
        ..Default::default()
    };
    let nodes = build_nodes(&[], Some(&extras), None, &Expansion::default(), "");
    let stash_labels: Vec<&str> = nodes
        .iter()
        .filter(|node| node.key.starts_with("stash:"))
        .map(|node| node.label.as_ref())
        .collect();
    assert_eq!(
        stash_labels,
        vec!["WIP on main", "a deliberate message", "something else"]
    );
    // `stash@{0}` comes first.
    let stash_keys: Vec<&str> = nodes
        .iter()
        .filter(|node| node.key.starts_with("stash:"))
        .map(|node| node.key.as_ref())
        .collect();
    assert_eq!(stash_keys, vec!["stash:0", "stash:1", "stash:2"]);
    assert_eq!(
        find(&nodes, "section:stashes").unwrap().trailing,
        Some(TreeNodeTrailing::Count("3".into()))
    );
}

#[test]
fn worktree_state_prefers_prunable_then_locked_then_bare_then_detached() {
    let worktree = |index: usize,
                    branch: Option<&str>,
                    bare: bool,
                    detached: bool,
                    locked: Option<&str>,
                    prunable: bool| Worktree {
        path: PathBuf::from(format!("/tmp/wt{index}")),
        branch: branch.map(str::to_owned),
        head: Some(oid()),
        bare,
        detached,
        locked: locked.map(str::to_owned),
        prunable,
        current: index == 0,
        main: index == 0,
    };
    let extras = SidebarExtras {
        worktrees: vec![
            worktree(0, Some("main"), true, true, Some("busy"), true),
            worktree(1, None, true, true, Some("busy"), false),
            worktree(2, None, true, true, None, false),
            worktree(3, None, false, true, None, false),
            worktree(4, Some("feat/x"), false, false, None, false),
            worktree(5, None, false, false, None, false),
        ],
        ..Default::default()
    };
    let nodes = build_nodes(&[], Some(&extras), None, &Expansion::default(), "");
    let states: Vec<Option<&TreeNodeTrailing>> = nodes
        .iter()
        .filter(|node| node.key.starts_with("wt:"))
        .map(|node| node.trailing.as_ref())
        .collect();
    assert_eq!(
        states,
        vec![
            Some(&TreeNodeTrailing::State("missing".into())),
            Some(&TreeNodeTrailing::State("locked".into())),
            Some(&TreeNodeTrailing::State("bare".into())),
            Some(&TreeNodeTrailing::State("detached".into())),
            Some(&TreeNodeTrailing::State("feat/x".into())),
            None,
        ]
    );
    // The worktree this repository was opened in is marked current; the
    // others are not.
    assert!(find(&nodes, "wt:/tmp/wt0").unwrap().current);
    assert!(!find(&nodes, "wt:/tmp/wt1").unwrap().current);
}

#[test]
fn submodule_states_map_to_their_text() {
    let extras = SidebarExtras {
        submodules: vec![
            Submodule {
                path: "vendor/a".to_owned(),
                oid: Some(oid()),
                state: SubmoduleState::Modified,
            },
            Submodule {
                path: "vendor/b".to_owned(),
                oid: None,
                state: SubmoduleState::Uninitialized,
            },
            Submodule {
                path: "vendor/c".to_owned(),
                oid: Some(oid()),
                state: SubmoduleState::Conflict,
            },
            Submodule {
                path: "vendor/d".to_owned(),
                oid: Some(oid()),
                state: SubmoduleState::Clean,
            },
        ],
        ..Default::default()
    };
    let nodes = build_nodes(&[], Some(&extras), None, &Expansion::default(), "");
    let states: Vec<Option<&TreeNodeTrailing>> = nodes
        .iter()
        .filter(|node| node.key.starts_with("sub:"))
        .map(|node| node.trailing.as_ref())
        .collect();
    assert_eq!(
        states,
        vec![
            Some(&TreeNodeTrailing::State("modified".into())),
            Some(&TreeNodeTrailing::State("not initialized".into())),
            Some(&TreeNodeTrailing::State("conflict".into())),
            None,
        ]
    );
    assert_eq!(find(&nodes, "sub:vendor/a").unwrap().label, "vendor/a");
}

#[test]
fn tracking_shows_ahead_behind_and_gone_and_the_head_branch() {
    let mut ahead = local("feat/ahead");
    ahead.ahead = 4;
    ahead.behind = 2;
    let mut gone = local("feat/gone");
    gone.upstream_gone = true;
    let refs = [local("main"), ahead, gone];
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let nodes = build_nodes(&refs, None, Some(&head), &Expansion::default(), "");
    assert_eq!(
        find(&nodes, "local:feat/ahead").unwrap().trailing,
        Some(TreeNodeTrailing::AheadBehind {
            ahead: 4,
            behind: 2
        })
    );
    assert_eq!(
        find(&nodes, "local:feat/gone").unwrap().trailing,
        Some(TreeNodeTrailing::State("gone".into()))
    );
    assert!(find(&nodes, "local:main").unwrap().current);
    assert!(!find(&nodes, "local:feat/gone").unwrap().current);
    assert_eq!(find(&nodes, "local:main").unwrap().trailing, None);
}

#[test]
fn a_collapsed_section_has_no_children() {
    let refs = [local("main"), local("feat/a")];
    let mut expansion = Expansion::default();
    expansion.toggle("section:local", true);
    let nodes = build_nodes(&refs, None, None, &expansion, "");
    assert!(!find(&nodes, "section:local").unwrap().expanded);
    assert!(nodes.iter().all(|node| !node.key.starts_with("local:")));
    assert!(nodes.iter().all(|node| !node.key.starts_with("folder:")));
}

#[test]
fn a_section_with_more_than_200_children_starts_collapsed() {
    let refs: Vec<Ref> = (0..201).map(|i| local(&format!("b{i}"))).collect();
    let nodes = build_nodes(&refs, None, None, &Expansion::default(), "");
    assert!(!find(&nodes, "section:local").unwrap().expanded);
    assert!(nodes.iter().all(|node| !node.key.starts_with("local:")));
}

#[test]
fn toggling_a_folder_expands_and_collapses_it() {
    let refs = [local("feat/a"), local("fix/b")];
    let mut expansion = Expansion::default();
    let nodes = build_nodes(&refs, None, None, &expansion, "");
    assert!(find(&nodes, "folder:feat").unwrap().expanded);
    assert!(find(&nodes, "local:feat/a").is_some());

    expansion.toggle("folder:feat", true);
    let nodes = build_nodes(&refs, None, None, &expansion, "");
    assert!(!find(&nodes, "folder:feat").unwrap().expanded);
    assert!(find(&nodes, "local:feat/a").is_none());
    // The other folder keeps its own state.
    assert!(find(&nodes, "local:fix/b").is_some());

    expansion.toggle("folder:feat", false);
    let nodes = build_nodes(&refs, None, None, &expansion, "");
    assert!(find(&nodes, "local:feat/a").is_some());
}

#[test]
fn a_remote_with_more_than_200_branches_starts_collapsed() {
    let refs: Vec<Ref> = (0..201)
        .map(|i| reference(RefKind::RemoteBranch, &format!("origin/b{i}")))
        .collect();
    let extras = SidebarExtras {
        remotes: vec!["origin".to_owned()],
        ..Default::default()
    };
    let nodes = build_nodes(&refs, Some(&extras), None, &Expansion::default(), "");
    assert!(!find(&nodes, "remote:origin").unwrap().expanded);
    assert!(nodes.iter().all(|node| !node.key.starts_with("rbranch:")));
}

#[test]
fn filtering_keeps_ancestors_and_hides_other_sections() {
    let refs = [
        local("main"),
        local("feat/ui/d"),
        local("fix/c"),
        reference(RefKind::Tag, "v1.0.0"),
    ];
    let mut expansion = Expansion::default();
    // A collapsed folder is forced open while filtering.
    expansion.toggle("folder:feat", true);
    let nodes = build_nodes(&refs, None, None, &expansion, "  UI  ");
    assert_eq!(
        keys(&nodes),
        vec![
            "section:local",
            "folder:feat",
            "folder:feat/ui",
            "local:feat/ui/d",
        ]
    );
    assert!(find(&nodes, "section:tags").is_none());
    assert!(find(&nodes, "local:main").is_none());
}

#[test]
fn filtering_counts_matches() {
    let refs = [
        local("feat/a"),
        local("feat/b"),
        local("fix/c"),
        reference(RefKind::Tag, "release-a"),
        reference(RefKind::Tag, "release-b"),
    ];
    let nodes = build_nodes(&refs, None, None, &Expansion::default(), "a");
    // "feat/a" and "feat/b" both match through the folder name.
    assert_eq!(
        find(&nodes, "section:local").unwrap().trailing,
        Some(TreeNodeTrailing::Count("2".into()))
    );
    assert_eq!(
        find(&nodes, "section:tags").unwrap().trailing,
        Some(TreeNodeTrailing::Count("2".into()))
    );
    assert!(find(&nodes, "section:tags").unwrap().expanded);
}

#[test]
fn filtering_matches_remote_branches_by_both_names() {
    let refs = [reference(RefKind::RemoteBranch, "origin/feat/idle-lanes")];
    let extras = SidebarExtras {
        remotes: vec!["origin".to_owned()],
        ..Default::default()
    };
    let nodes = build_nodes(
        &refs,
        Some(&extras),
        None,
        &Expansion::default(),
        "feat/idle",
    );
    assert_eq!(
        keys(&nodes),
        vec![
            "section:remotes",
            "remote:origin",
            "rbranch:origin/feat/idle-lanes",
        ]
    );
    // The `<remote>/<branch>` form matches too.
    let nodes = build_nodes(
        &refs,
        Some(&extras),
        None,
        &Expansion::default(),
        "origin/feat",
    );
    assert!(find(&nodes, "rbranch:origin/feat/idle-lanes").is_some());
}

#[test]
fn filtering_matches_stashes_worktrees_and_submodules() {
    let extras = SidebarExtras {
        stashes: vec![Stash {
            index: 0,
            oid: oid(),
            message: "On main: keep me".to_owned(),
        }],
        worktrees: vec![Worktree {
            path: PathBuf::from("/tmp/feature-wt"),
            branch: Some("feature".to_owned()),
            head: Some(oid()),
            bare: false,
            detached: false,
            locked: None,
            prunable: false,
            current: true,
            main: true,
        }],
        submodules: vec![Submodule {
            path: "vendor/lib".to_owned(),
            oid: Some(oid()),
            state: SubmoduleState::Clean,
        }],
        ..Default::default()
    };
    let nodes = build_nodes(&[], Some(&extras), None, &Expansion::default(), "keep me");
    assert_eq!(keys(&nodes), vec!["section:stashes", "stash:0"]);
    let nodes = build_nodes(
        &[],
        Some(&extras),
        None,
        &Expansion::default(),
        "feature-wt",
    );
    assert!(find(&nodes, "wt:/tmp/feature-wt").is_some());
    let nodes = build_nodes(&[], Some(&extras), None, &Expansion::default(), "stash@{0}");
    assert!(find(&nodes, "stash:0").is_some());
    let nodes = build_nodes(&[], Some(&extras), None, &Expansion::default(), "vendor");
    assert!(find(&nodes, "sub:vendor/lib").is_some());
}

#[test]
fn a_filter_with_no_match_builds_nothing() {
    let refs = [local("main")];
    let nodes = build_nodes(&refs, None, None, &Expansion::default(), "zzz");
    assert!(nodes.is_empty());
}

#[test]
fn clearing_the_filter_restores_the_expansion_overrides() {
    let refs = [local("feat/a")];
    let mut expansion = Expansion::default();
    expansion.toggle("folder:feat", true);
    let collapsed = build_nodes(&refs, None, None, &expansion, "");
    assert!(find(&collapsed, "local:feat/a").is_none());

    // The filter forces the folder open and matches its leaf.
    let filtered = build_nodes(&refs, None, None, &expansion, "a");
    assert!(find(&filtered, "local:feat/a").is_some());
    assert!(find(&filtered, "folder:feat").unwrap().expanded);

    // Clearing it brings the user's collapse back untouched.
    let cleared = build_nodes(&refs, None, None, &expansion, "");
    assert!(find(&cleared, "local:feat/a").is_none());
    assert!(!find(&cleared, "folder:feat").unwrap().expanded);
}

#[test]
fn sections_show_counts_and_the_head_branch() {
    let refs = [
        local("main"),
        local("feat/lanes"),
        reference(RefKind::RemoteBranch, "origin/main"),
        reference(RefKind::RemoteBranch, "origin/HEAD"),
        reference(RefKind::Tag, "v0.3.0"),
    ];
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let nodes = build_nodes(&refs, None, Some(&head), &Expansion::default(), "");
    assert_eq!(
        labels(&nodes),
        vec![
            "Local branches",
            "main",
            "feat",
            "lanes",
            "Remotes",
            "origin",
            "main",
            "Tags",
            "v0.3.0",
            "Stashes",
            "Worktrees",
            "Submodules",
        ]
    );
    assert!(nodes[0].section);
    assert!(nodes[0].expanded);
    assert_eq!(nodes[0].trailing, Some(TreeNodeTrailing::Count("2".into())));
    assert!(find(&nodes, "local:main").unwrap().current);
    assert!(!find(&nodes, "local:feat/lanes").unwrap().current);
    // `origin/HEAD` is a symbolic ref, not a branch row.
    assert!(nodes.iter().all(|node| node.label != "HEAD"));
    // The later sections have headers but, without extras, no counts.
    assert!(find(&nodes, "section:stashes").unwrap().trailing.is_none());
    assert_eq!(
        find(&nodes, "section:tags").unwrap().trailing,
        Some(TreeNodeTrailing::Count("1".into()))
    );
}

#[test]
fn loading_refs_show_headers_without_counts() {
    let nodes = sidebar_nodes(None, None, None, &Expansion::default(), "", None);
    assert_eq!(nodes.len(), 6);
    assert!(nodes.iter().all(|node| node.section));
    assert!(nodes.iter().all(|node| node.trailing.is_none()));
}

#[test]
fn selection_marks_the_matching_leaf() {
    let refs = [reference(RefKind::Tag, "v1")];
    let nodes = sidebar_nodes(
        Some(&refs),
        None,
        None,
        &Expansion::default(),
        "",
        Some("tag:v1"),
    );
    let tag = nodes.iter().find(|node| node.label == "v1").unwrap();
    assert!(tag.selected);
}

fn oid_of(byte: u8) -> Oid {
    Oid::from_hex(&format!("{byte:02x}").repeat(20)).unwrap()
}

fn worktree(path: &str, locked: Option<&str>) -> Worktree {
    Worktree {
        path: PathBuf::from(path),
        branch: None,
        head: Some(oid()),
        bare: false,
        detached: false,
        locked: locked.map(str::to_owned),
        prunable: false,
        current: false,
        main: false,
    }
}

#[test]
fn commit_for_resolves_every_leaf_kind() {
    let mut main = local("main");
    main.target = oid_of(0x11);
    let mut remote = reference(RefKind::RemoteBranch, "origin/feat");
    remote.target = oid_of(0x22);
    let mut tag = reference(RefKind::Tag, "v1");
    tag.target = oid_of(0x33);
    let refs = [main, remote, tag];

    let mut with_head = worktree("/tmp/with-head", None);
    with_head.head = Some(oid_of(0x55));
    let mut no_head = worktree("/tmp/no-head", None);
    no_head.head = None;
    let extras = SidebarExtras {
        stashes: vec![Stash {
            index: 0,
            oid: oid_of(0x44),
            message: "WIP on main: x".to_owned(),
        }],
        worktrees: vec![with_head, no_head],
        submodules: vec![Submodule {
            path: "vendor/a".to_owned(),
            oid: Some(oid()),
            state: SubmoduleState::Clean,
        }],
        ..Default::default()
    };

    assert_eq!(
        commit_for("local:main", &refs, Some(&extras)),
        Some(oid_of(0x11))
    );
    assert_eq!(
        commit_for("rbranch:origin/feat", &refs, Some(&extras)),
        Some(oid_of(0x22))
    );
    assert_eq!(
        commit_for("tag:v1", &refs, Some(&extras)),
        Some(oid_of(0x33))
    );
    assert_eq!(
        commit_for("stash:0", &refs, Some(&extras)),
        Some(oid_of(0x44))
    );
    assert_eq!(
        commit_for("wt:/tmp/with-head", &refs, Some(&extras)),
        Some(oid_of(0x55))
    );
    // A worktree with no HEAD has no commit to reveal.
    assert_eq!(commit_for("wt:/tmp/no-head", &refs, Some(&extras)), None);
    // Stashes and worktrees need their lists.
    assert_eq!(commit_for("stash:0", &refs, None), None);
    assert_eq!(commit_for("wt:/tmp/with-head", &refs, None), None);
    // A stash index that is gone.
    assert_eq!(commit_for("stash:7", &refs, Some(&extras)), None);

    // No jump for submodules, folders, sections or unknown keys.
    assert_eq!(commit_for("sub:vendor/a", &refs, Some(&extras)), None);
    assert_eq!(commit_for("folder:feat", &refs, Some(&extras)), None);
    assert_eq!(commit_for("section:local", &refs, Some(&extras)), None);
    assert_eq!(commit_for("unknown", &refs, Some(&extras)), None);
    // A stale key whose ref is gone.
    assert_eq!(commit_for("local:gone", &refs, Some(&extras)), None);
    assert_eq!(
        commit_for("rbranch:origin/gone", &refs, Some(&extras)),
        None
    );
    assert_eq!(commit_for("tag:gone", &refs, Some(&extras)), None);
}

/// A separator is written `—` so a menu is one comparable label list.
fn menu_labels(entries: &[SidebarMenuEntry]) -> Vec<&str> {
    entries
        .iter()
        .map(|entry| match entry {
            SidebarMenuEntry::Item(item) => item.label.as_str(),
            SidebarMenuEntry::Separator => "—",
        })
        .collect()
}

fn hosted_ref(name: &str, kind: RefKind, upstream: Option<&str>) -> Ref {
    Ref {
        full_name: format!("refs/{name}"),
        name: name.to_owned(),
        kind,
        target: oid_of(0x01),
        upstream: upstream.map(str::to_owned),
        ahead: 0,
        behind: 0,
        upstream_gone: false,
    }
}

fn hosted_extras(urls: &[(&str, &str)]) -> SidebarExtras {
    SidebarExtras {
        remote_targets: urls
            .iter()
            .map(|(name, url)| RemoteTargets {
                name: (*name).to_owned(),
                fetch_url: (*url).to_owned(),
                push_urls: vec![(*url).to_owned()],
            })
            .collect(),
        ..SidebarExtras::default()
    }
}

#[test]
fn create_pull_request_follows_open_on_host_or_joins_the_copy_group() {
    let head = Head::Branch {
        name: "main".to_owned(),
        target: None,
    };
    let extras = hosted_extras(&[("origin", "git@github.com:o/r.git")]);
    let refs = [
        hosted_ref("main", RefKind::LocalBranch, Some("origin/main")),
        hosted_ref("loose", RefKind::LocalBranch, None),
    ];
    let links = web_links::host_links(&[], &extras.remote_targets, None);

    // A branch with an upstream has "Open on GitHub": the new item follows it.
    let mut with_open = sidebar_menu_with_links(
        "local:main",
        Some(&head),
        Some(&extras),
        Some(&refs),
        &links,
        Operation::None,
    );
    with_create_pull_request(&mut with_open, "main", forge::ServiceKind::GitHub);
    let labels = menu_labels(&with_open);
    let open = labels.iter().position(|l| *l == "Open on GitHub").unwrap();
    assert_eq!(labels[open + 1], "Create pull request…");
    assert_eq!(labels.last(), Some(&"Copy branch name"));

    // Without an upstream there is no "Open on": a group of its own above Copy.
    let mut without = sidebar_menu_with_links(
        "local:loose",
        Some(&head),
        Some(&extras),
        Some(&refs),
        &links,
        Operation::None,
    );
    with_create_pull_request(&mut without, "loose", forge::ServiceKind::GitLab);
    let labels = menu_labels(&without);
    let n = labels.len();
    assert_eq!(
        &labels[n - 4..],
        ["—", "Create merge request…", "—", "Copy branch name"]
    );
    let SidebarMenuEntry::Item(item) = &without[n - 3] else {
        panic!("an item")
    };
    assert!(item.enabled());
    assert_eq!(
        item.action,
        SidebarAction::CreatePullRequest("loose".to_owned())
    );
}

#[test]
fn open_on_host_items_follow_the_design_order() {
    let head = Head::Branch {
        name: "main".to_owned(),
        target: None,
    };
    let extras = hosted_extras(&[("origin", "git@github.com:o/r.git")]);
    let refs = [
        hosted_ref("main", RefKind::LocalBranch, Some("origin/main")),
        hosted_ref("loose", RefKind::LocalBranch, None),
        hosted_ref("v1", RefKind::Tag, None),
    ];
    let links = web_links::host_links(&[], &extras.remote_targets, None);
    let menu = |key: &str| {
        sidebar_menu_with_links(
            key,
            Some(&head),
            Some(&extras),
            Some(&refs),
            &links,
            Operation::None,
        )
    };
    let labels = |key: &str| {
        menu(key)
            .iter()
            .map(|entry| match entry {
                SidebarMenuEntry::Item(item) => item.label.clone(),
                SidebarMenuEntry::Separator => "—".to_owned(),
            })
            .collect::<Vec<_>>()
    };

    let local = labels("local:main");
    assert_eq!(
        local[local.len() - 4..],
        ["—", "Open on GitHub", "—", "Copy branch name"]
    );
    // No upstream, no page on the host.
    assert!(!labels("local:loose")
        .iter()
        .any(|l| l.starts_with("Open on")));
    assert_eq!(
        labels("rbranch:origin/dev")[3..],
        [
            "—",
            "Delete remote branch…",
            "—",
            "Open on GitHub",
            "—",
            "Copy branch name"
        ]
    );
    let tag = labels("tag:v1");
    assert_eq!(
        tag[2..],
        [
            "Push tag to origin",
            "—",
            "Open on GitHub",
            "—",
            "Rename tag…",
            "Delete tag"
        ]
    );
    assert_eq!(
        labels("remote:origin"),
        [
            "Fetch",
            "Edit remote…",
            "—",
            "Account…",
            "Open on GitHub",
            "—",
            "Remove remote"
        ]
    );

    let open = |key: &str| {
        menu(key).into_iter().find_map(|entry| match entry {
            SidebarMenuEntry::Item(item) => match item.action {
                SidebarAction::OpenUrl { url, host } => Some((url, host)),
                _ => None,
            },
            SidebarMenuEntry::Separator => None,
        })
    };
    let github = |url: &str| Some((url.to_owned(), "github.com".to_owned()));
    assert_eq!(
        open("local:main"),
        github("https://github.com/o/r/tree/main")
    );
    assert_eq!(
        open("rbranch:origin/dev"),
        github("https://github.com/o/r/tree/dev")
    );
    assert_eq!(
        open("tag:v1"),
        github("https://github.com/o/r/releases/tag/v1")
    );
    assert_eq!(open("remote:origin"), github("https://github.com/o/r"));
}

#[test]
fn without_a_known_host_the_menus_are_unchanged() {
    let head = Head::Branch {
        name: "main".to_owned(),
        target: None,
    };
    let extras = hosted_extras(&[("origin", "https://git.corp.example/o/r.git")]);
    let refs = [hosted_ref(
        "main",
        RefKind::LocalBranch,
        Some("origin/main"),
    )];
    let links = web_links::host_links(&[], &extras.remote_targets, None);
    assert!(links.is_empty());
    for key in [
        "local:main",
        "rbranch:origin/main",
        "tag:v1",
        "remote:origin",
    ] {
        assert_eq!(
            menu_labels(&sidebar_menu_with_links(
                key,
                Some(&head),
                Some(&extras),
                Some(&refs),
                &links,
                Operation::None
            )),
            menu_labels(&sidebar_menu(
                key,
                Some(&head),
                Some(&extras),
                Some(&refs),
                Operation::None
            )),
            "{key}"
        );
    }
}

#[test]
fn submodule_menu_enables_open_only_when_initialised() {
    let extras = SidebarExtras {
        submodules: vec![
            Submodule {
                path: "vendor/a".to_owned(),
                oid: Some(oid()),
                state: SubmoduleState::Clean,
            },
            Submodule {
                path: "vendor/b".to_owned(),
                oid: None,
                state: SubmoduleState::Uninitialized,
            },
        ],
        ..Default::default()
    };
    let ready = sidebar_menu("sub:vendor/a", None, Some(&extras), None, Operation::None);
    assert_eq!(
        menu_item(&ready, "Update submodule").action,
        SidebarAction::UpdateSubmodule("vendor/a".to_owned())
    );
    assert_eq!(
        menu_item(&ready, "Open in new window").action,
        SidebarAction::OpenSubmodule("vendor/a".to_owned())
    );
    let missing = sidebar_menu("sub:vendor/b", None, Some(&extras), None, Operation::None);
    assert!(menu_item(&missing, "Update submodule").enabled());
    assert!(!menu_item(&missing, "Open in new window").enabled());
}

fn menu_item<'a>(entries: &'a [SidebarMenuEntry], label: &str) -> &'a SidebarMenuItem {
    entries
        .iter()
        .find_map(|entry| match entry {
            SidebarMenuEntry::Item(item) if item.label == label => Some(item),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no `{label}` item in the menu"))
}

#[test]
fn every_menu_kind_lists_the_designs_items_in_order() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let extras = SidebarExtras {
        remote_targets: vec![targets("origin", "https://github.com/o/r.git", &[])],
        worktrees: vec![
            worktree("/tmp/plain", None),
            worktree("/tmp/locked", Some("busy")),
        ],
        ..Default::default()
    };

    assert_eq!(
        menu_labels(&sidebar_menu(
            "local:feat/idle-lanes",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Checkout",
            "Show all commits of feat/idle-lanes",
            "Merge feat/idle-lanes into main…",
            "Rebase main onto feat/idle-lanes",
            "—",
            "Rename…",
            "Set upstream",
            "Delete branch",
            "—",
            "Copy branch name",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "rbranch:origin/feat/idle-lanes",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Checkout as local branch",
            "Show all commits of origin/feat/idle-lanes",
            "Merge origin/feat/idle-lanes into main…",
            "—",
            "Delete remote branch…",
            "Copy branch name",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "tag:v1",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Checkout",
            "Create branch here…",
            "Push tag to origin",
            "—",
            "Rename tag…",
            "Delete tag",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "stash:0",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Apply stash",
            "Pop stash",
            "View changes",
            "—",
            "Drop stash",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "remote:origin",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Fetch",
            "Edit remote…",
            "—",
            "Account…",
            "—",
            "Remove remote"
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "wt:/tmp/plain",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Open in new window",
            "Rename worktree…",
            "Manage worktrees…",
            "Add worktree…",
            "—",
            "Lock",
            "Remove worktree…",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "wt:/tmp/locked",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Open in new window",
            "Rename worktree…",
            "Manage worktrees…",
            "Add worktree…",
            "—",
            "Unlock",
            "Remove worktree…",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "sub:vendor/a",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec!["Update submodule", "Open in new window"]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "section:remotes",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Add remote…",
            "—",
            "Fetch all remotes",
            "Prune stale remote branches",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "section:tags",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Create tag…",
            "—",
            "Fetch tags from origin",
            "Push all tags to origin",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "section:worktrees",
            Some(&head),
            Some(&extras),
            None,
            Operation::None
        )),
        vec![
            "Manage worktrees…",
            "Add worktree…",
            "—",
            "Prune missing worktrees",
            "Refresh list",
        ]
    );
    // The other sections, folders and unknown keys have no menu.
    assert!(sidebar_menu(
        "section:local",
        Some(&head),
        Some(&extras),
        None,
        Operation::None
    )
    .is_empty());
    assert!(sidebar_menu(
        "section:stashes",
        Some(&head),
        Some(&extras),
        None,
        Operation::None
    )
    .is_empty());
    assert!(sidebar_menu(
        "section:submodules",
        Some(&head),
        Some(&extras),
        None,
        Operation::None
    )
    .is_empty());
    assert!(sidebar_menu(
        "folder:feat",
        Some(&head),
        Some(&extras),
        None,
        Operation::None
    )
    .is_empty());
    assert!(sidebar_menu("unknown", Some(&head), Some(&extras), None, Operation::None).is_empty());
}

#[test]
fn merge_is_enabled_for_another_local_branch() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let menu = sidebar_menu("local:feat/x", Some(&head), None, None, Operation::None);
    let merge = menu_item(&menu, "Merge feat/x into main…");
    assert!(merge.enabled());
    assert_eq!(merge.action, SidebarAction::Merge("feat/x".to_owned()));
    // Rebase stays disabled until its own stage.
    assert!(!menu_item(&menu, "Rebase main onto feat/x").enabled());
}

#[test]
fn merge_is_disabled_for_the_current_branch() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let menu = sidebar_menu("local:main", Some(&head), None, None, Operation::None);
    let merge = menu_item(&menu, "Merge main into main…");
    assert!(!merge.enabled());
    assert_eq!(merge.action, SidebarAction::None);
}

#[test]
fn merge_is_disabled_while_an_operation_is_stopped() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    for operation in [Operation::Merge, Operation::Squash, Operation::CherryPick] {
        let local = sidebar_menu("local:feat/x", Some(&head), None, None, operation);
        assert!(!menu_item(&local, "Merge feat/x into main…").enabled());
        let remote = sidebar_menu("rbranch:origin/feat/x", Some(&head), None, None, operation);
        assert!(!menu_item(&remote, "Merge origin/feat/x into main…").enabled());
    }
    let local = sidebar_menu("local:feat/x", Some(&head), None, None, Operation::None);
    assert!(menu_item(&local, "Merge feat/x into main…").enabled());
}

#[test]
fn merge_is_disabled_on_a_detached_head() {
    let detached = Head::Detached(oid());
    let local = sidebar_menu("local:feat/x", Some(&detached), None, None, Operation::None);
    assert!(!menu_item(&local, "Merge feat/x into HEAD…").enabled());
    let remote = sidebar_menu(
        "rbranch:origin/feat/x",
        Some(&detached),
        None,
        None,
        Operation::None,
    );
    assert!(!menu_item(&remote, "Merge origin/feat/x into HEAD…").enabled());
    let unread = sidebar_menu("local:feat/x", None, None, None, Operation::None);
    assert!(!menu_item(&unread, "Merge feat/x into HEAD…").enabled());
}

#[test]
fn merge_is_enabled_for_a_remote_branch() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let menu = sidebar_menu(
        "rbranch:origin/feat/x",
        Some(&head),
        None,
        None,
        Operation::None,
    );
    let merge = menu_item(&menu, "Merge origin/feat/x into main…");
    assert!(merge.enabled());
    assert_eq!(
        merge.action,
        SidebarAction::Merge("origin/feat/x".to_owned())
    );
}

#[test]
fn a_detached_head_says_head_in_the_branch_menus() {
    let detached = Head::Detached(oid());
    assert_eq!(
        menu_labels(&sidebar_menu(
            "local:feat/x",
            Some(&detached),
            None,
            None,
            Operation::None
        )),
        vec![
            "Checkout",
            "Show all commits of feat/x",
            "Merge feat/x into HEAD…",
            "Rebase HEAD onto feat/x",
            "—",
            "Rename…",
            "Set upstream",
            "Delete branch",
            "—",
            "Copy branch name",
        ]
    );
    assert_eq!(
        menu_labels(&sidebar_menu(
            "rbranch:origin/feat/x",
            Some(&detached),
            None,
            None,
            Operation::None
        )),
        vec![
            "Checkout as local branch",
            "Show all commits of origin/feat/x",
            "Merge origin/feat/x into HEAD…",
            "—",
            "Delete remote branch…",
            "Copy branch name",
        ]
    );
    // HEAD not read yet is named the same way.
    assert_eq!(
        menu_labels(&sidebar_menu(
            "local:feat/x",
            None,
            None,
            None,
            Operation::None
        ))[2],
        "Merge feat/x into HEAD…"
    );
}

#[test]
fn stage_seven_and_eight_actions_are_enabled() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let extras = SidebarExtras {
        remotes: vec!["origin".into()],
        remote_targets: vec![targets("origin", "https://github.com/o/r.git", &[])],
        worktrees: vec![worktree("/tmp/wt", None)],
        ..Default::default()
    };
    let keys = [
        "local:feat/idle-lanes",
        "rbranch:origin/feat/idle-lanes",
        "tag:v1",
        "stash:0",
        "remote:origin",
        "wt:/tmp/wt",
        "sub:vendor/a",
        "section:remotes",
        "section:tags",
        "section:worktrees",
    ];
    for key in keys {
        let entries = sidebar_menu(key, Some(&head), Some(&extras), None, Operation::None);
        let enabled: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                SidebarMenuEntry::Item(item) if item.enabled() => Some(item.label.as_str()),
                _ => None,
            })
            .collect();
        let expected: &[&str] = match key {
            "local:feat/idle-lanes" => &[
                "Checkout",
                "Show all commits of feat/idle-lanes",
                "Merge feat/idle-lanes into main…",
                "Rename…",
                "Set upstream",
                "Delete branch",
                "Copy branch name",
            ],
            "rbranch:origin/feat/idle-lanes" => &[
                "Checkout as local branch",
                "Show all commits of origin/feat/idle-lanes",
                "Merge origin/feat/idle-lanes into main…",
                "Delete remote branch…",
                "Copy branch name",
            ],
            "tag:v1" => &[
                "Checkout",
                "Push tag to origin",
                "Rename tag…",
                "Delete tag",
            ],
            "stash:0" => &["Apply stash", "Pop stash", "View changes", "Drop stash"],
            // Open in new window stays disabled: this fixture has no
            // initialised `vendor/a`.
            "sub:vendor/a" => &["Update submodule"],
            "remote:origin" => &["Fetch", "Edit remote…", "Account…", "Remove remote"],
            "wt:/tmp/wt" => &[
                "Open in new window",
                "Rename worktree…",
                "Manage worktrees…",
                "Add worktree…",
                "Lock",
                "Remove worktree…",
            ],
            "section:remotes" => &[
                "Add remote…",
                "Fetch all remotes",
                "Prune stale remote branches",
            ],
            "section:tags" => &[
                "Create tag…",
                "Fetch tags from origin",
                "Push all tags to origin",
            ],
            "section:worktrees" => &[
                "Manage worktrees…",
                "Add worktree…",
                "Prune missing worktrees",
                "Refresh list",
            ],
            _ => &[],
        };
        assert_eq!(enabled, expected, "wrong enabled items for `{key}`");
    }

    // The local branch copies its full name.
    let local_menu = sidebar_menu(
        "local:feat/idle-lanes",
        Some(&head),
        Some(&extras),
        None,
        Operation::None,
    );
    assert_eq!(
        menu_item(&local_menu, "Copy branch name").action,
        SidebarAction::CopyText("feat/idle-lanes".to_owned())
    );
    // A remote branch copies `<remote>/<branch>`.
    let remote_menu = sidebar_menu(
        "rbranch:origin/feat/idle-lanes",
        Some(&head),
        Some(&extras),
        None,
        Operation::None,
    );
    assert_eq!(
        menu_item(&remote_menu, "Copy branch name").action,
        SidebarAction::CopyText("origin/feat/idle-lanes".to_owned())
    );
    // Refresh list reloads the sidebar's lists.
    let worktrees_menu = sidebar_menu(
        "section:worktrees",
        Some(&head),
        Some(&extras),
        None,
        Operation::None,
    );
    assert_eq!(
        menu_item(&worktrees_menu, "Refresh list").action,
        SidebarAction::Refresh
    );
    // A tag resolves its commit so "Create branch here…" can open.
    let refs = vec![Ref {
        full_name: "refs/tags/v1".into(),
        name: "v1".into(),
        kind: RefKind::Tag,
        target: oid(),
        upstream: None,
        ahead: 0,
        behind: 0,
        upstream_gone: false,
    }];
    let tag_menu = sidebar_menu(
        "tag:v1",
        Some(&head),
        Some(&extras),
        Some(&refs),
        Operation::None,
    );
    assert_eq!(
        menu_item(&tag_menu, "Create branch here…").action,
        SidebarAction::CreateBranchAt(oid())
    );
    // The current branch is neither checked out nor deleted.
    let current = sidebar_menu(
        "local:main",
        Some(&head),
        Some(&extras),
        None,
        Operation::None,
    );
    assert_eq!(menu_item(&current, "Checkout").action, SidebarAction::None);
    assert_eq!(
        menu_item(&current, "Delete branch").action,
        SidebarAction::None
    );
    // The stage 8 network actions are wired.
    assert_eq!(
        menu_item(&remote_menu, "Delete remote branch…").action,
        SidebarAction::DeleteRemoteBranch("origin/feat/idle-lanes".to_owned())
    );
    assert_eq!(
        menu_item(&tag_menu, "Push tag to origin").action,
        SidebarAction::PushTag("v1".to_owned())
    );
    let stash_menu = sidebar_menu("stash:0", Some(&head), Some(&extras), None, Operation::None);
    assert_eq!(
        menu_item(&stash_menu, "View changes").action,
        SidebarAction::ViewStash(0)
    );
    // The shortcut hints of the design are kept.
    assert_eq!(
        menu_item(&local_menu, "Checkout").shortcut.as_deref(),
        Some("Enter")
    );
    assert_eq!(
        menu_item(&local_menu, "Rename…").shortcut.as_deref(),
        Some("F2")
    );
    assert_eq!(
        menu_item(&local_menu, "Delete branch").shortcut.as_deref(),
        Some("Del")
    );
    assert!(menu_item(&local_menu, "Delete branch").danger);
    let remotes_menu = sidebar_menu(
        "section:remotes",
        Some(&head),
        Some(&extras),
        None,
        Operation::None,
    );
    assert_eq!(
        menu_item(&remotes_menu, "Fetch all remotes")
            .shortcut
            .as_deref(),
        Some("Ctrl+Shift+F")
    );
}

#[test]
fn shortcut_actions_follow_the_menu_hints() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let run = |key: &str, hint: &str| {
        shortcut_action(key, hint, Some(&head), None, None, Operation::None)
    };
    assert_eq!(
        run("local:feat", "Enter"),
        Some(SidebarAction::CheckoutBranch("feat".into()))
    );
    assert_eq!(run("local:main", "Enter"), None, "the current branch");
    assert_eq!(
        run("rbranch:origin/x", "Enter"),
        Some(SidebarAction::CheckoutRemoteBranch("origin/x".into()))
    );
    assert_eq!(
        run("tag:v1", "Enter"),
        Some(SidebarAction::CheckoutTag("v1".into()))
    );
    assert_eq!(run("stash:0", "Enter"), None);
    assert_eq!(
        run("local:feat", "F2"),
        Some(SidebarAction::RenameBranch("feat".into()))
    );
    assert_eq!(
        run("tag:v1", "F2"),
        Some(SidebarAction::RenameTag("v1".into()))
    );
    assert_eq!(
        run("wt:/tmp/w", "F2"),
        Some(SidebarAction::RenameWorktree("/tmp/w".into()))
    );
    assert_eq!(
        run("local:feat", "Del"),
        Some(SidebarAction::DeleteBranch("feat".into()))
    );
    assert_eq!(run("local:main", "Del"), None, "the current branch");
    assert_eq!(
        run("tag:v1", "Del"),
        Some(SidebarAction::DeleteTag("v1".into()))
    );
    assert_eq!(run("stash:2", "Del"), Some(SidebarAction::DropStash(2)));
    assert_eq!(
        run("remote:origin", "Del"),
        Some(SidebarAction::RemoveRemote("origin".into()))
    );
    assert_eq!(
        run("wt:/tmp/w", "Del"),
        Some(SidebarAction::RemoveWorktree("/tmp/w".into()))
    );
    assert_eq!(run("section:tags", "Del"), None);
}

fn worktree_entry(
    name: &str,
    branch: Option<&str>,
    main: bool,
    last_used: Option<u64>,
) -> WorktreeEntry {
    WorktreeEntry {
        worktree: Worktree {
            path: PathBuf::from(format!("/tmp/{name}")),
            branch: branch.map(str::to_owned),
            head: None,
            bare: false,
            detached: branch.is_none(),
            locked: None,
            prunable: false,
            current: false,
            main,
        },
        changes: Vec::new(),
        missing: false,
        head_summary: None,
        ahead: 0,
        behind: 0,
        has_upstream: false,
        last_used,
    }
}

fn panel_names(entries: &[WorktreeEntry], query: &str) -> Vec<String> {
    worktree_panel_rows(entries, query)
        .iter()
        .map(|entry| entry.name())
        .collect()
}

#[test]
fn the_panel_pins_main_first_then_orders_by_recency() {
    // The model hands them over current first; main is not the current one.
    let entries = [
        worktree_entry("review", Some("feat/palette"), false, Some(300)),
        worktree_entry("app", Some("main"), true, Some(10)),
        worktree_entry("hotfix", Some("fix/git"), false, Some(500)),
        worktree_entry("bisect", None, false, None),
    ];
    assert_eq!(
        panel_names(&entries, ""),
        ["app", "hotfix", "review", "bisect"]
    );
}

#[test]
fn the_panel_filter_matches_name_and_branch_ignoring_case() {
    let entries = [
        worktree_entry("app", Some("main"), true, None),
        worktree_entry("review", Some("feat/Palette"), false, None),
        worktree_entry("bisect", None, false, None),
    ];
    assert_eq!(panel_names(&entries, "PAL"), ["review"]);
    assert_eq!(panel_names(&entries, " bis "), ["bisect"]);
    assert_eq!(panel_names(&entries, "main"), ["app"]);
    // The panel's "detached HEAD" label is not searchable text.
    assert!(panel_names(&entries, "detached").is_empty());
    assert!(panel_names(&entries, "nothing").is_empty());
}

#[test]
fn the_worktree_menu_follows_the_designs_disabled_rules() {
    let disabled = |entry: &WorktreeEntry| -> Vec<(&'static str, bool)> {
        worktree_menu(entry)
            .into_iter()
            .flatten()
            // Leaked so the expectations below stay `&str` literals; test-only.
            .map(|item| {
                let label: &'static str = Box::leak(item.label.to_string().into_boxed_str());
                (label, item.disabled)
            })
            .collect()
    };
    // The main, current worktree: no switch, no lock, no remove.
    let mut main = worktree_entry("app", Some("main"), true, None);
    main.worktree.current = true;
    assert_eq!(
        disabled(&main),
        [
            ("Switch to this worktree", true),
            ("Open in new window", false),
            ("Reveal in file manager", false),
            ("Copy path", false),
            ("Lock", true),
            ("Remove worktree…", true),
        ]
    );
    // A plain linked worktree: everything is available; a lock flips the
    // label.
    let mut linked = worktree_entry("hotfix", Some("fix"), false, None);
    assert!(disabled(&linked).iter().all(|(_, off)| !off));
    linked.worktree.locked = Some("why".to_owned());
    assert!(disabled(&linked).contains(&("Unlock", false)));
    // A missing folder cannot be opened, revealed, switched to or locked,
    // but its record can be copied and removed.
    linked.missing = true;
    assert_eq!(
        disabled(&linked),
        [
            ("Switch to this worktree", true),
            ("Open in new window", true),
            ("Reveal in file manager", true),
            ("Copy path", false),
            ("Unlock", true),
            ("Remove worktree…", false),
        ]
    );
    // The separator sits between Copy path and Lock/Unlock.
    assert!(worktree_menu(&linked)[4].is_none());
}

fn targets(name: &str, fetch: &str, push: &[&str]) -> RemoteTargets {
    RemoteTargets {
        name: name.to_owned(),
        fetch_url: fetch.to_owned(),
        push_urls: push.iter().map(|s| (*s).to_owned()).collect(),
    }
}

#[test]
fn push_tag_is_hidden_without_a_remote() {
    let none = sidebar_menu("tag:v1", None, None, None, Operation::None);
    assert!(!menu_labels(&none).contains(&"Push tag to origin"));
    let extras = SidebarExtras {
        remote_targets: vec![targets("origin", "https://github.com/o/r.git", &[])],
        ..Default::default()
    };
    let some = sidebar_menu("tag:v1", None, Some(&extras), None, Operation::None);
    assert!(menu_item(&some, "Push tag to origin").enabled());
}

#[test]
fn a_branch_named_head_is_not_current_when_detached() {
    let detached = Head::Detached(Oid::from_hex(&"ab".repeat(20)).unwrap());
    let menu = sidebar_menu("local:HEAD", Some(&detached), None, None, Operation::None);
    assert!(menu_item(&menu, "Checkout").enabled());
    assert!(menu_item(&menu, "Delete branch").enabled());
}

#[test]
fn the_remote_menu_names_account_for_a_plain_and_a_multi_push_remote() {
    let extras = SidebarExtras {
        remotes: vec!["origin".into(), "publish".into()],
        remote_targets: vec![
            targets(
                "origin",
                "https://github.com/a/b.git",
                &["https://github.com/a/b.git"],
            ),
            targets(
                "publish",
                "https://github.com/a/b.git",
                &["https://github.com/a/b.git", "https://codeberg.org/a/b.git"],
            ),
        ],
        ..Default::default()
    };
    let plain = sidebar_menu("remote:origin", None, Some(&extras), None, Operation::None);
    assert_eq!(
        menu_labels(&plain),
        vec![
            "Fetch",
            "Edit remote…",
            "—",
            "Account…",
            "—",
            "Remove remote"
        ]
    );
    assert_eq!(
        menu_item(&plain, "Account…").action,
        SidebarAction::RemoteAccount("origin".into())
    );
    let multi = sidebar_menu("remote:publish", None, Some(&extras), None, Operation::None);
    assert_eq!(
        menu_labels(&multi),
        vec![
            "Fetch",
            "Edit remote…",
            "—",
            "Accounts for push URLs…",
            "—",
            "Remove remote"
        ]
    );
    assert_eq!(
        menu_item(&multi, "Accounts for push URLs…").action,
        SidebarAction::RemotePushAccounts("publish".into())
    );
}

fn chip_of(text: &str, warn: bool) -> remote_accounts::Chip {
    remote_accounts::Chip {
        text: text.to_owned(),
        warn,
        tooltip: format!("tip {text}"),
    }
}

fn display_with(chip: Option<&str>, add: bool) -> RemoteDisplay {
    RemoteDisplay {
        service: Some(ServiceKind::GitHub),
        chip: chip.map(|text| chip_of(text, true)),
        tooltip: Some("origin · github.com".into()),
        add_account: add.then(|| remote_accounts::AddAccount {
            kind: ServiceKind::GitHub,
            host: "github.com".into(),
            label: "Add account for github.com".into(),
            tooltip: "Add an account for github.com and use it for origin".into(),
        }),
        ..Default::default()
    }
}

#[test]
fn a_remote_row_carries_its_chip_and_an_add_account_row_comes_first() {
    let refs = [reference(RefKind::RemoteBranch, "origin/main")];
    let extras = SidebarExtras {
        remotes: vec!["origin".to_owned()],
        ..Default::default()
    };
    let mut remotes = RemoteDisplays::new();
    remotes.insert("origin".into(), display_with(Some("no account"), true));
    let nodes = sidebar_nodes_with(
        Some(&refs),
        None,
        Some(&extras),
        &remotes,
        &Expansion::default(),
        "",
        None,
    );
    let origin = find(&nodes, "remote:origin").unwrap();
    assert_eq!(origin.icon, Some(IconName::Github));
    assert_eq!(
        origin.trailing,
        Some(TreeNodeTrailing::Chip {
            text: "no account".into(),
            warn: true,
            tooltip: Some("tip no account".into())
        })
    );
    assert_eq!(origin.tooltip.as_deref(), Some("origin · github.com"));
    let add = find(&nodes, "addacc:origin").unwrap();
    assert_eq!(add.label, "Add account for github.com");
    assert_eq!((add.level, add.icon), (2, Some(IconName::Plus)));
    assert!(add.accent);
    assert_eq!(
        add.tooltip.as_deref(),
        Some("Add an account for github.com and use it for origin")
    );
    let at = |key: &str| nodes.iter().position(|n| n.key == key).unwrap();
    assert!(at("remote:origin") < at("addacc:origin"));
    assert!(at("addacc:origin") < at("rbranch:origin/main"));
    // Without displays the row is the plain cloud, no chip.
    let plain = sidebar_nodes(
        Some(&refs),
        None,
        Some(&extras),
        &Expansion::default(),
        "",
        None,
    );
    let origin = find(&plain, "remote:origin").unwrap();
    assert_eq!(
        (origin.icon, origin.trailing.clone()),
        (Some(IconName::Cloud), None)
    );
    assert!(find(&plain, "addacc:origin").is_none());
}

#[test]
fn a_service_without_an_icon_gets_its_monogram_badge() {
    let extras = SidebarExtras {
        remotes: vec!["work".to_owned()],
        ..Default::default()
    };
    let mut remotes = RemoteDisplays::new();
    remotes.insert(
        "work".into(),
        RemoteDisplay {
            service: Some(ServiceKind::GitLab),
            ..Default::default()
        },
    );
    let nodes = sidebar_nodes_with(
        Some(&[]),
        None,
        Some(&extras),
        &remotes,
        &Expansion::default(),
        "",
        None,
    );
    let work = find(&nodes, "remote:work").unwrap();
    assert_eq!(work.badge.as_deref(), Some("GL"));
    assert_eq!(work.icon, Some(IconName::Cloud));
}

#[test]
fn a_multi_push_remote_lists_fetch_and_push_rows_before_the_branches() {
    let refs = [reference(RefKind::RemoteBranch, "publish/main")];
    let extras = SidebarExtras {
        remotes: vec!["publish".to_owned()],
        ..Default::default()
    };
    let row = |label: &str, service, chip: Option<&str>| remote_accounts::PushRow {
        host: String::new(),
        label: label.to_owned(),
        service: Some(service),
        chip: chip.map(|text| chip_of(text, false)),
    };
    let mut remotes = RemoteDisplays::new();
    remotes.insert(
        "publish".into(),
        RemoteDisplay {
            service: None,
            chip: Some(chip_of("2 push URLs", false)),
            tooltip: Some("publish · pushes to 2 targets".into()),
            add_account: None,
            fetch: Some(row(
                "fetch → github.com",
                ServiceKind::GitHub,
                Some("mira-k"),
            )),
            pushes: vec![
                row("push → github.com", ServiceKind::GitHub, Some("mira-k")),
                row("push → codeberg.org", ServiceKind::Gitea, None),
            ],
        },
    );
    let nodes = sidebar_nodes_with(
        Some(&refs),
        None,
        Some(&extras),
        &remotes,
        &Expansion::default(),
        "",
        None,
    );
    assert_eq!(
        nodes
            .iter()
            .skip(2)
            .take(5)
            .map(|n| (n.label.as_ref(), n.level))
            .collect::<Vec<_>>(),
        vec![
            ("publish", 1),
            ("fetch → github.com", 2),
            ("push → github.com", 2),
            ("push → codeberg.org", 2),
            ("main", 2)
        ]
    );
    let publish = find(&nodes, "remote:publish").unwrap();
    assert_eq!(publish.icon, Some(IconName::Cloud));
    assert_eq!(
        publish.tooltip.as_deref(),
        Some("publish · pushes to 2 targets")
    );
    let chip = |key: &str| match &find(&nodes, key).unwrap().trailing {
        Some(TreeNodeTrailing::Chip { text, .. }) => Some(text.to_string()),
        _ => None,
    };
    assert_eq!(chip("remote:publish").as_deref(), Some("2 push URLs"));
    assert_eq!(chip("fetchurl:publish").as_deref(), Some("mira-k"));
    assert_eq!(chip("pushurl:publish:0").as_deref(), Some("mira-k"));
    assert_eq!(chip("pushurl:publish:1"), None);
    // Gitea has no icon of its own: the badge stands in.
    assert_eq!(
        find(&nodes, "pushurl:publish:1").unwrap().badge.as_deref(),
        Some("GT")
    );
}
