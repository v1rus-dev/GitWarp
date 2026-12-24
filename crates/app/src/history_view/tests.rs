use super::*;
use gpui::px;

#[test]
fn formats_unix_time() {
    assert_eq!(format_time(0), "1970-01-01 00:00");
    assert_eq!(format_time(1_700_000_000), "2023-11-14 22:13");
    assert_eq!(format_time(951_782_400), "2000-02-29 00:00");
    assert_eq!(format_time_tooltip(0), "1970-01-01 00:00 UTC");
}

#[test]
fn the_hash_is_abbreviated_to_seven_characters() {
    let oid = Oid::from_hex("0123456789abcdef0123456789abcdef01234567").unwrap();
    assert_eq!(short_hash(&oid), "0123456");
}

fn oid(byte: u8) -> Oid {
    Oid::from_hex(&format!("{byte:02x}").repeat(20)).unwrap()
}

fn reference(kind: git_core::RefKind, full_name: &str, name: &str, target: Oid) -> Ref {
    Ref {
        full_name: full_name.to_owned(),
        name: name.to_owned(),
        kind,
        target,
        upstream: None,
        ahead: 0,
        behind: 0,
        upstream_gone: false,
    }
}

fn local(name: &str, target: Oid) -> Ref {
    reference(
        git_core::RefKind::LocalBranch,
        &format!("refs/heads/{name}"),
        name,
        target,
    )
}

fn remote(name: &str, target: Oid) -> Ref {
    reference(
        git_core::RefKind::RemoteBranch,
        &format!("refs/remotes/{name}"),
        name,
        target,
    )
}

fn remote_targets(list: &[(&str, &str)]) -> Vec<RemoteTargets> {
    list.iter()
        .map(|(name, url)| RemoteTargets {
            name: (*name).to_owned(),
            fetch_url: (*url).to_owned(),
            push_urls: vec![(*url).to_owned()],
        })
        .collect()
}

/// A row menu over `refs` with HEAD `head`, one remote `origin` on GitHub
/// and no stopped operation.
fn row_menu(commit: Oid, head: Option<Head>, refs: Vec<Ref>) -> Rc<RowMenu> {
    let targets = remote_targets(&[("origin", "https://github.com/o/r.git")]);
    let links = web_links::host_links(&[], &targets, None);
    let rows = ref_menus::commit_ref_rows(commit, head.as_ref(), &refs, &targets);
    let reset_branch = match &head {
        Some(Head::Branch { name, .. }) => name.clone(),
        _ => "HEAD".to_owned(),
    };
    let ctx = RefMenuCtx {
        head,
        refs: refs.into(),
        links: links.clone(),
        targets,
        operation: Operation::None,
        filter: None,
    };
    Rc::new(RowMenu {
        hash: commit.to_string(),
        card: CommitCard::bare(commit),
        summary: "Subject".to_owned(),
        author: "Ann <ann@example.com>".to_owned(),
        reset_branch,
        rows,
        ctx: Rc::new(ctx),
        pr_kinds: Rc::default(),
        on_action: Rc::new(|_, _, _| {}),
        on_sidebar: None,
        open_links: links,
    })
}

/// Labels of the entries; a rule is `---`, the filter field `<filter>`.
fn labels(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item) => item.label.to_string(),
            MenuEntry::Separator => "---".to_owned(),
            MenuEntry::Header(header) => header.label.to_string(),
            MenuEntry::Filter { .. } => "<filter>".to_owned(),
        })
        .collect()
}

fn find<'a>(entries: &'a [MenuEntry], label: &str) -> &'a MenuItem {
    entries
        .iter()
        .find_map(|entry| match entry {
            MenuEntry::Item(item) if item.label.as_ref() == label => Some(item),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no item {label:?} in {:?}", labels(entries)))
}

/// The entries of the item's cascading child panel.
fn open(entries: &[MenuEntry], label: &str) -> Vec<MenuEntry> {
    let submenu = find(entries, label)
        .submenu
        .clone()
        .unwrap_or_else(|| panic!("{label:?} is not a submenu"));
    submenu()
}

/// What follows the ref rows: the commit's own actions.
const COMMIT_BLOCK: [&str; 9] = [
    "Checkout this commit",
    "Create branch here…",
    "Create tag here…",
    "---",
    "Cherry-pick",
    "Revert commit",
    "Reset main to here…",
    "---",
    "Copy",
];

fn main_head(commit: Oid) -> Option<Head> {
    Some(Head::Branch {
        name: "main".to_owned(),
        target: Some(commit),
    })
}

#[test]
fn a_row_without_refs_starts_with_the_commit_block() {
    let menu = row_menu(oid(1), main_head(oid(9)), vec![]);
    let mut expected = COMMIT_BLOCK.map(str::to_owned).to_vec();
    expected.push("Open on GitHub".to_owned());
    assert_eq!(labels(&menu.entries()), expected);
}

#[test]
fn a_row_with_one_ref_still_shows_a_ref_row_with_a_submenu() {
    let commit = oid(1);
    let menu = row_menu(commit, main_head(oid(9)), vec![local("feat", commit)]);
    let entries = menu.entries();

    assert_eq!(labels(&entries)[..2], ["feat", "---"]);
    let row = find(&entries, "feat");
    assert_eq!(row.icon, Some(IconName::Branch));
    assert!(!row.accent_icon);
    assert_eq!(row.hint, None);
    let section = labels(&open(&entries, "feat"));
    assert_eq!(section[..2], ["feat", "Switch to feat"]);
}

#[test]
fn the_head_branch_row_is_accented_and_hints_head_and_its_remote_twin() {
    let commit = oid(1);
    let refs = vec![
        local("main", commit),
        remote("origin/main", commit),
        remote("origin/zed", commit),
        local("feat", commit),
    ];
    let menu = row_menu(commit, main_head(commit), refs);
    let entries = menu.entries();

    // HEAD, other locals, then remote-only branches.
    assert_eq!(labels(&entries)[..4], ["main", "feat", "origin/zed", "---"]);
    let head = find(&entries, "main");
    assert!(head.accent_icon);
    assert_eq!(head.hint.as_deref(), Some("HEAD +origin"));
    assert_eq!(find(&entries, "origin/zed").icon, Some(IconName::Cloud));
    // The merged pair has one section per ref.
    let section = labels(&open(&entries, "main"));
    assert_eq!(section.iter().filter(|l| *l == "main").count(), 1);
    assert!(section.contains(&"origin/main".to_owned()));
    assert!(find(&open(&entries, "main"), "Switch to main").disabled);
}

#[test]
fn more_than_six_refs_keep_five_and_a_filtered_more_refs_row() {
    let commit = oid(1);
    let refs: Vec<Ref> = (0..9).map(|n| local(&format!("b{n}"), commit)).collect();
    let menu = row_menu(commit, main_head(oid(9)), refs);
    let entries = menu.entries();

    assert_eq!(
        labels(&entries)[..7],
        ["b0", "b1", "b2", "b3", "b4", "More refs (4)", "---"]
    );
    let more = open(&entries, "More refs (4)");
    assert_eq!(labels(&more), ["<filter>", "b5", "b6", "b7", "b8"]);
    // Its rows are ref rows with their own submenus.
    assert!(find(&more, "b5").submenu.is_some());

    let six: Vec<Ref> = (0..6).map(|n| local(&format!("b{n}"), commit)).collect();
    let menu = row_menu(commit, main_head(oid(9)), six);
    assert!(!labels(&menu.entries())
        .iter()
        .any(|l| l.starts_with("More refs")));
}

#[test]
fn create_pull_request_follows_the_service_of_each_branch() {
    let commit = oid(1);
    let mut menu = row_menu(commit, main_head(oid(9)), vec![local("feat", commit)]);
    let has_pr = |menu: &Rc<RowMenu>| {
        labels(&open(&menu.entries(), "feat"))
            .iter()
            .any(|l| l.starts_with("Create "))
    };
    assert!(!has_pr(&menu), "no hook answer, no item");
    Rc::get_mut(&mut menu).unwrap().pr_kinds =
        Rc::new(HashMap::from([("feat".to_owned(), ServiceKind::GitLab)]));
    let section = labels(&open(&menu.entries(), "feat"));
    assert!(section.contains(&"Create merge request…".to_owned()));
}

#[test]
fn copy_offers_the_commit_texts_and_a_link_per_host() {
    let commit = oid(1);
    let menu = row_menu(commit, main_head(oid(9)), vec![]);
    let copy = open(&menu.entries(), "Copy");
    assert_eq!(
        labels(&copy),
        [
            "Commit hash",
            "Short hash",
            "Subject",
            "Full message",
            "Author",
            "Link on GitHub"
        ]
    );
    assert_eq!(
        find(&copy, "Commit hash").shortcut.as_deref(),
        Some("Ctrl+C")
    );
}

#[test]
fn commit_menu_offers_open_on_one_host_or_one_per_host() {
    let commit = oid(1);
    let extras = [
        ("origin", "https://github.com/o/r.git"),
        ("publish", "https://gitlab.com/g/r.git"),
    ];
    let menu = |n: usize| {
        let mut menu = row_menu(commit, None, Vec::new());
        Rc::get_mut(&mut menu).unwrap().open_links =
            web_links::host_links(&[], &remote_targets(&extras[..n]), None);
        menu
    };
    let tail = |menu: &Rc<RowMenu>| labels(&menu.entries())[COMMIT_BLOCK.len() - 1..].to_vec();
    assert_eq!(tail(&menu(0)), ["Copy"]);
    assert_eq!(tail(&menu(1)), ["Copy", "Open on GitHub"]);
    assert_eq!(
        tail(&menu(2)),
        [
            "Copy",
            "Open on GitHub (origin)",
            "Open on GitLab (publish)"
        ]
    );
    // The links in "Copy ›" tell the hosts apart the same way.
    let copy = labels(&open(&menu(2).entries(), "Copy"));
    assert_eq!(
        copy[5..],
        ["Link on GitHub (origin)", "Link on GitLab (publish)"]
    );
}

#[test]
fn badges_open_their_ref_menu_but_overflow_and_detached_head_do_not() {
    let spec = |kind, label: &str| BadgeSpec {
        kind,
        label: label.to_owned().into(),
        tooltip: "".into(),
        remotes: Vec::new(),
    };
    let name_of = |spec: BadgeSpec| badge_row(&spec).map(|row| row.name);
    assert_eq!(
        name_of(spec(RefKind::Head, "main")).as_deref(),
        Some("main")
    );
    assert_eq!(name_of(spec(RefKind::Head, "HEAD")), None);
    assert_eq!(name_of(spec(RefKind::Overflow, "+3")), None);
    assert!(matches!(
        badge_row(&spec(RefKind::Remote, "origin/main"))
            .unwrap()
            .kind,
        RefRowKind::Remote
    ));
    assert!(matches!(
        badge_row(&spec(RefKind::Tag, "v1.0")).unwrap().kind,
        RefRowKind::Tag
    ));
    let head = badge_row(&spec(RefKind::Head, "main")).unwrap();
    assert!(head.is_head());

    // A merged badge's menu has one section per ref.
    let merged = BadgeSpec {
        kind: RefKind::Local,
        label: "main".into(),
        tooltip: "refs/heads/main".into(),
        remotes: vec![SharedString::from("origin")],
    };
    let row = badge_row(&merged).unwrap();
    let commit = oid(1);
    let menu = row_menu(
        commit,
        main_head(commit),
        vec![local("main", commit), remote("origin/main", commit)],
    );
    let entries = ref_menu_entries(ref_menus::badge_sections(&menu.ctx, &row, None), None);
    let headers: Vec<String> = entries
        .iter()
        .filter_map(|entry| match entry {
            MenuEntry::Header(header) => Some(header.label.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(headers, ["main", "origin/main"]);
}

#[test]
fn badges_order_head_locals_remotes_and_tags_without_duplicating_head() {
    let head_oid = oid(1);
    let refs = vec![
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/main",
            "main",
            head_oid,
        ),
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/zeta",
            "zeta",
            head_oid,
        ),
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/alpha",
            "alpha",
            head_oid,
        ),
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/origin/main",
            "origin/main",
            head_oid,
        ),
        // Symbolic remote refs are duplicates of a real branch.
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/origin/HEAD",
            "origin/HEAD",
            head_oid,
        ),
        reference(git_core::RefKind::Tag, "refs/tags/v1", "v1", head_oid),
        reference(git_core::RefKind::Stash, "refs/stash", "stash", head_oid),
        reference(
            git_core::RefKind::Other,
            "refs/notes/commits",
            "refs/notes/commits",
            head_oid,
        ),
    ];
    let head = Head::Branch {
        name: "main".to_owned(),
        target: Some(head_oid),
    };
    let badges = build_badges(Some(&head), &refs);
    let row = &badges[&head_oid];
    let labels: Vec<(&RefKind, &str)> = row
        .iter()
        .map(|spec| (&spec.kind, spec.label.as_ref()))
        .collect();
    assert_eq!(
        labels,
        vec![
            (&RefKind::Head, "main"),
            (&RefKind::Local, "alpha"),
            (&RefKind::Local, "zeta"),
            (&RefKind::Tag, "v1"),
        ]
    );
    // HEAD's branch and `origin/main` are the same commit: one badge.
    assert_eq!(row[0].remotes, vec![SharedString::from("origin")]);
    // The HEAD badge names its branch's full ref.
    assert_eq!(row[0].tooltip.as_ref(), "refs/heads/main");
    // Every other badge points at its own full ref name.
    assert_eq!(row[2].tooltip.as_ref(), "refs/heads/zeta");
    assert_eq!(row[3].tooltip.as_ref(), "refs/tags/v1");
}

#[test]
fn a_local_branch_and_its_remote_on_the_same_commit_merge_into_one_badge() {
    let commit = oid(1);
    let refs = vec![
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/main",
            "main",
            oid(9),
        ),
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/feat",
            "feat",
            commit,
        ),
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/origin/feat",
            "origin/feat",
            commit,
        ),
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/origin/HEAD",
            "origin/HEAD",
            commit,
        ),
    ];
    let head = Head::Branch {
        name: "main".to_owned(),
        target: Some(oid(9)),
    };

    let badges = build_badges(Some(&head), &refs);

    assert_eq!(
        badges[&commit],
        vec![BadgeSpec {
            kind: RefKind::Local,
            label: "feat".into(),
            tooltip: "refs/heads/feat".into(),
            remotes: vec![SharedString::from("origin")],
        }]
    );
    assert_eq!(
        remote_suffix(&badges[&commit][0].remotes).as_deref(),
        Some("+origin")
    );
}

#[test]
fn a_head_badge_merges_its_remote_on_the_same_commit() {
    let commit = oid(1);
    let refs = vec![
        local("main", commit),
        remote("origin/main", commit),
        remote("origin/HEAD", commit),
    ];
    let head = Head::Branch {
        name: "main".to_owned(),
        target: Some(commit),
    };

    let badges = build_badges(Some(&head), &refs);

    assert_eq!(
        badges[&commit],
        vec![BadgeSpec {
            kind: RefKind::Head,
            label: "main".into(),
            tooltip: "refs/heads/main".into(),
            remotes: vec![SharedString::from("origin")],
        }]
    );
}

#[test]
fn a_symbolic_remote_head_is_never_a_badge() {
    let commit = oid(1);
    let refs = vec![remote("origin/HEAD", commit)];

    let badges = build_badges(None, &refs);

    assert!(badges.is_empty(), "{badges:?}");
}

#[test]
fn a_remote_on_another_commit_stays_its_own_badge() {
    let local_commit = oid(1);
    let remote_commit = oid(2);
    let refs = vec![
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/feat",
            "feat",
            local_commit,
        ),
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/origin/feat",
            "origin/feat",
            remote_commit,
        ),
    ];
    let head = Head::Branch {
        name: "main".to_owned(),
        target: Some(oid(9)),
    };

    let badges = build_badges(Some(&head), &refs);

    assert_eq!(badges[&local_commit].len(), 1);
    assert!(badges[&local_commit][0].remotes.is_empty());
    assert_eq!(
        badges[&remote_commit],
        vec![BadgeSpec {
            kind: RefKind::Remote,
            label: "origin/feat".into(),
            tooltip: "refs/remotes/origin/feat".into(),
            remotes: Vec::new(),
        }]
    );
}

#[test]
fn several_remotes_on_the_same_commit_merge_into_one_badge() {
    let commit = oid(1);
    let refs = vec![
        reference(
            git_core::RefKind::LocalBranch,
            "refs/heads/feat",
            "feat",
            commit,
        ),
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/upstream/feat",
            "upstream/feat",
            commit,
        ),
        reference(
            git_core::RefKind::RemoteBranch,
            "refs/remotes/origin/feat",
            "origin/feat",
            commit,
        ),
    ];
    let head = Head::Branch {
        name: "main".to_owned(),
        target: Some(oid(9)),
    };

    let badges = build_badges(Some(&head), &refs);

    assert_eq!(badges[&commit].len(), 1);
    assert_eq!(
        badges[&commit][0].remotes,
        vec![SharedString::from("origin"), SharedString::from("upstream")]
    );
    assert_eq!(
        remote_suffix(&badges[&commit][0].remotes).as_deref(),
        Some("+2")
    );
}

#[test]
fn detached_head_gets_a_head_badge_and_keeps_the_branches() {
    let detached = oid(2);
    let branch = oid(3);
    let refs = vec![reference(
        git_core::RefKind::LocalBranch,
        "refs/heads/main",
        "main",
        branch,
    )];
    let badges = build_badges(Some(&Head::Detached(detached)), &refs);
    assert_eq!(
        badges[&detached],
        vec![BadgeSpec {
            kind: RefKind::Head,
            label: "HEAD".into(),
            tooltip: "HEAD".into(),
            remotes: Vec::new(),
        }]
    );
    assert_eq!(badges[&branch][0].kind, RefKind::Local);
}

#[test]
fn an_unborn_branch_has_no_head_badge() {
    let refs = vec![reference(
        git_core::RefKind::LocalBranch,
        "refs/heads/main",
        "main",
        oid(4),
    )];
    let head = Head::Branch {
        name: "main".to_owned(),
        target: None,
    };
    let badges = build_badges(Some(&head), &refs);
    assert!(badges.is_empty(), "the current branch is not drawn twice");
}

#[test]
fn badge_overflow_keeps_room_for_text_and_head() {
    let widths = [100., 100., 100.];
    // All three fit and leave the 80 px text minimum.
    assert_eq!(
        badge_overflow(&widths, 500., 6., 30.),
        BadgeFit {
            shown: 3,
            collapsed: false
        }
    );
    // Two badges leave the text its room, but a third would not; the
    // hidden one needs the +N badge, which does not fit beside two.
    assert_eq!(
        badge_overflow(&widths, 300., 6., 30.),
        BadgeFit {
            shown: 1,
            collapsed: true
        }
    );
    // A wide cell fits the two badges and the +N.
    assert_eq!(
        badge_overflow(&widths, 340., 6., 30.),
        BadgeFit {
            shown: 2,
            collapsed: true
        }
    );
}

#[test]
fn badge_overflow_always_shows_head() {
    assert_eq!(
        badge_overflow(&[400., 100.], 100., 6., 30.),
        BadgeFit {
            shown: 1,
            collapsed: true
        }
    );
    assert_eq!(
        badge_overflow(&[], 100., 6., 30.),
        BadgeFit {
            shown: 0,
            collapsed: false
        }
    );
    // One badge is never collapsed into a "+N".
    assert_eq!(
        badge_overflow(&[400.], 100., 6., 30.),
        BadgeFit {
            shown: 1,
            collapsed: false
        }
    );
}

/// The table for `pane_width` with every column at its default width.
fn default_columns(pane_width: f32) -> Columns {
    columns(
        pane_width,
        GRAPH_WIDTH_DEFAULT,
        AUTHOR_WIDTH_DEFAULT,
        DATE_WIDTH_DEFAULT,
        HASH_WIDTH_DEFAULT,
    )
}

#[test]
fn summary_width_subtracts_the_fixed_columns_and_gaps() {
    let wide = default_columns(1200.);
    assert_eq!(summary_width(1200., wide), 674.);
    let medium = default_columns(560.);
    assert_eq!(
        summary_width(560., medium),
        560. - 2. * SIDE_MARGIN
            - PAD_LEFT
            - PAD_RIGHT
            - medium.graph
            - medium.author.unwrap()
            - medium.date
            - 3. * COL_GAP
    );
    // A pane narrower than its fixed columns leaves nothing, not a
    // negative width.
    assert_eq!(summary_width(10., wide), 0.);
}

#[test]
fn columns_drop_the_wide_columns_at_the_container_queries() {
    // 560 px is the design's first breakpoint: Hash goes; the saved Author
    // and Date widths stay.
    let medium = default_columns(560.);
    assert_eq!(medium.hash, None);
    assert_eq!(medium.author, Some(AUTHOR_WIDTH_DEFAULT));
    assert_eq!(medium.date, DATE_WIDTH_DEFAULT);
    assert_eq!(medium.graph, GRAPH_WIDTH_DEFAULT);

    // 460 px is the second: Author goes too.
    let narrow = default_columns(460.);
    assert_eq!(narrow.hash, None);
    assert_eq!(narrow.author, None);
    assert_eq!(narrow.date, DATE_WIDTH_DEFAULT);
    assert_eq!(narrow.graph, GRAPH_WIDTH_DEFAULT);

    // A wide pane keeps all five columns.
    let wide = default_columns(1200.);
    assert_eq!(wide.author, Some(AUTHOR_WIDTH_DEFAULT));
    assert_eq!(wide.date, DATE_WIDTH_DEFAULT);
    assert_eq!(wide.hash, Some(HASH_WIDTH_DEFAULT));
}

#[test]
fn columns_have_no_fixed_graph_max_only_the_summary_minimum() {
    // A 400 px graph fits the pane and is used as saved.
    assert_eq!(
        columns(
            1200.,
            400.,
            AUTHOR_WIDTH_DEFAULT,
            DATE_WIDTH_DEFAULT,
            HASH_WIDTH_DEFAULT
        )
        .graph,
        400.
    );
    // 306 px is the room a 800 px pane leaves after the other columns,
    // the gaps and the 80 px summary minimum.
    assert_eq!(columns(800., 400., 130., 104., 64.).graph, 306.);
    // No 480 px cap: the pane's room alone bounds the graph.
    let huge = columns(1200., 9999., 130., 104., 64.);
    assert_eq!(huge.graph, 706.);
    assert!(huge.graph > 480.);
    assert_eq!(summary_width(1200., huge), SUMMARY_MIN);
    // At 560 / 460 the saved graph is narrowed to keep the summary room.
    assert_eq!(columns(560., 480., 130., 104., 64.).graph, 148.);
    assert_eq!(columns(460., 480., 130., 104., 64.).graph, 196.);
    // The 40 px floor holds whatever the file or the pane says.
    assert_eq!(columns(1200., 1., 130., 104., 64.).graph, GRAPH_MIN);
    assert_eq!(columns(300., 480., 130., 104., 64.).graph, GRAPH_MIN);
    // A saved width that no longer fits a shrunk window is narrowed so the
    // summary keeps its minimum.
    assert_eq!(
        summary_width(600., columns(600., 112., 900., 104., 64.)),
        SUMMARY_MIN
    );
}

#[test]
fn every_column_respects_its_minimum() {
    let tiny = columns(1200., 1., 1., 1., 1.);
    assert_eq!(tiny.graph, GRAPH_MIN);
    assert_eq!(tiny.author, Some(AUTHOR_WIDTH_MIN));
    assert_eq!(tiny.date, DATE_WIDTH_MIN);
    assert_eq!(tiny.hash, Some(HASH_WIDTH_MIN));
}

#[test]
fn a_dragged_column_may_not_squeeze_the_summary_below_its_minimum() {
    let wide = default_columns(1200.);
    // Each column may grow until only the 80 px summary minimum is left.
    assert_eq!(
        clamp_column_width(ResizeColumn::Graph, 9999., 1200., wide),
        706.
    );
    assert_eq!(
        clamp_column_width(ResizeColumn::Author, 9999., 1200., wide),
        724.
    );
    assert_eq!(
        clamp_column_width(ResizeColumn::Date, 9999., 1200., wide),
        698.
    );
    assert_eq!(
        clamp_column_width(ResizeColumn::Hash, 9999., 1200., wide),
        658.
    );
    // Each column also stops at its own minimum.
    assert_eq!(
        clamp_column_width(ResizeColumn::Graph, 0., 1200., wide),
        GRAPH_MIN
    );
    assert_eq!(
        clamp_column_width(ResizeColumn::Author, 0., 1200., wide),
        AUTHOR_WIDTH_MIN
    );
    assert_eq!(
        clamp_column_width(ResizeColumn::Date, 0., 1200., wide),
        DATE_WIDTH_MIN
    );
    assert_eq!(
        clamp_column_width(ResizeColumn::Hash, 0., 1200., wide),
        HASH_WIDTH_MIN
    );
}

#[test]
fn fitting_the_graph_leaves_room_and_stays_in_range() {
    assert_eq!(fit_width(0.), GRAPH_MIN);
    assert_eq!(fit_width(GRAPH_WIDTH_DEFAULT), 120.);
    assert_eq!(fit_width(412.), GRAPH_FIT_MAX);
    // A wide graph (241 lanes, 3374 px) still fits at the 420 px cap.
    assert_eq!(fit_width(3374.), GRAPH_FIT_MAX);
}

#[test]
fn clipped_lanes_count_the_centres_past_the_column_edge() {
    let geometry = ColumnGeometry {
        xs: vec![8., 24., 40., 56.],
        folded: vec![false; 4],
        width: 64.,
        folded_count: 0,
    };
    // A centre exactly on the edge is not clipped.
    // (the painted centres are 10, 26, 42, 58 with the 2 px inset).
    assert_eq!(clipped_lanes(&geometry, 64.), 0);
    assert_eq!(clipped_lanes(&geometry, 58.), 0);
    assert_eq!(clipped_lanes(&geometry, 32.), 2);
    assert_eq!(clipped_lanes(&geometry, 26.), 2);
    assert_eq!(clipped_lanes(&geometry, 10.), 3);
}

#[test]
fn skeleton_widths_are_cell_percentages() {
    let wide = default_columns(1200.);
    assert_eq!(skeleton_width(SkeletonColumn::Summary, 0, wide), px(144.));
    assert_eq!(
        skeleton_width(SkeletonColumn::Summary, 1, wide),
        px(SKELETON_SUMMARY_REF * 0.77)
    );
    assert_eq!(skeleton_width(SkeletonColumn::Author, 0, wide), px(65.));
    assert_eq!(skeleton_width(SkeletonColumn::Date, 4, wide), px(62.4));
    assert_eq!(skeleton_width(SkeletonColumn::Hash, 4, wide), px(51.2));
    // The narrow table uses the saved date column without an author.
    let narrow = default_columns(460.);
    assert_eq!(
        skeleton_width(SkeletonColumn::Date, 4, narrow),
        px(DATE_WIDTH_DEFAULT * (skeleton_percent(SkeletonColumn::Date, 4) / 100.))
    );
}

#[test]
fn body_text_tracks_its_code_runs() {
    let body = BodyText::new()
        .plain("GitWarp needs git ")
        .plain("2.31.0")
        .plain(" or newer. System git at ")
        .code("/usr/bin/git")
        .plain(" reports 2.28.1.");
    assert_eq!(body.code.len(), 1);
    let range = body.code[0].clone();
    assert_eq!(&body.text[range], "/usr/bin/git");
}

#[test]
fn highlight_runs_cover_the_text_and_paint_only_the_match() {
    let style = TextStyle {
        color: gpui::black(),
        font_family: FONT_UI.into(),
        font_size: FS_SM.into(),
        ..TextStyle::default()
    };
    let highlight = gpui::blue();
    let matched = [std::ops::Range { start: 4, end: 7 }];
    let runs = text_runs("Fix the parser", &matched, &style, highlight);
    assert_eq!(
        runs.iter().map(|run| run.len).collect::<Vec<_>>(),
        vec![4, 3, 7]
    );
    assert_eq!(runs[0].background_color, None);
    assert_eq!(runs[1].background_color, Some(highlight));
    assert_eq!(runs[2].background_color, None);
    // The unhighlighted runs keep the cell's colour and font.
    assert!(runs.iter().all(|run| run.color == style.color));
    assert!(runs
        .iter()
        .all(|run| run.font.family == style.font().family));

    // Every occurrence is painted, with the plain gap in between.
    let runs = text_runs("ab ab", &[0..2, 3..5], &style, highlight);
    assert_eq!(
        runs.iter().map(|run| run.len).collect::<Vec<_>>(),
        vec![2, 1, 2]
    );
    assert_eq!(runs[0].background_color, Some(highlight));
    assert_eq!(runs[1].background_color, None);
    assert_eq!(runs[2].background_color, Some(highlight));

    // A range that does not sit on a character boundary is ignored, and
    // the cell is still laid out whole.
    let matched = [std::ops::Range { start: 1, end: 3 }];
    let runs = text_runs("Ünï", &matched, &style, highlight);
    assert_eq!(runs.iter().map(|run| run.len).sum::<usize>(), 5);
    assert!(runs.iter().all(|run| run.background_color.is_none()));
}

#[test]
fn body_runs_use_the_mono_font_for_code_only() {
    let body = BodyText::new()
        .plain("The command ")
        .code("git log --all --date-order")
        .plain(" failed with exit code 128.");
    let style = body_style(ui::Theme::light().colors);
    let runs = body.runs(&style);
    assert_eq!(runs.len(), 3);
    assert_eq!(
        (runs[0].len, runs[1].len, runs[2].len),
        (
            "The command ".len(),
            "git log --all --date-order".len(),
            " failed with exit code 128.".len(),
        )
    );
    assert_eq!(runs[0].font.family.as_ref(), FONT_UI);
    assert_eq!(runs[1].font.family.as_ref(), FONT_MONO);
    assert_eq!(runs[2].font.family.as_ref(), FONT_UI);
    // Same colour across the sentence.
    assert!(runs.iter().all(|run| run.color == style.color));
    assert!(runs.iter().all(|run| run.font.weight == style.font_weight));
}

#[test]
fn page_steps_are_one_viewport_minus_a_row() {
    // 26 px rows: a full page leaves one row of overlap, and a viewport
    // shorter than a row still moves by one.
    assert_eq!(page_rows(0., 26.), 1);
    assert_eq!(page_rows(26., 26.), 1);
    assert_eq!(page_rows(51., 26.), 1);
    assert_eq!(page_rows(52., 26.), 1);
    assert_eq!(page_rows(260., 26.), 9);
    assert_eq!(page_rows(259., 26.), 8);
    assert_eq!(page_rows(620., 26.), 22);
}

/// The test root: the history view plus the overlay stack, like the
/// workspace renders them in the app.
struct GraphMenuTestRoot {
    history: gpui::Entity<HistoryView>,
}

impl Render for GraphMenuTestRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .child(self.history.clone())
            .child(ui::overlay::render_overlays(window, cx))
    }
}

/// Right-clicking the graph header opens the two-item graph menu, and its
/// first item toggles the idle-lane collapse.
#[gpui::test]
fn right_clicking_the_graph_header_opens_the_graph_menu(cx: &mut gpui::TestAppContext) {
    use git_core::GitChoice;
    use gpui::{
        point, size, AppContext, Bounds, Modifiers, VisualTestContext, WindowBackgroundAppearance,
        WindowBounds, WindowDecorations, WindowOptions,
    };

    let repo = crate::test_support::TempRepo::new("graph-header-menu");
    let git = crate::test_support::git();
    cx.update(ui::init).expect("ui::init");
    let handle = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(960.), px(620.)),
                ))),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |window, cx| {
                // The history view is the window root so the test can read
                // its state; the workspace only supplies the weak handle.
                let workspace =
                    cx.new(|cx| Workspace::new(None, Ok(git.clone()), GitChoice::Auto, window, cx));
                let history = cx.new(|cx| {
                    HistoryView::open(
                        repo.path().to_path_buf(),
                        Ok(git.clone()),
                        workspace.downgrade(),
                        Rc::new(|_, _, _| {}),
                        true,
                        cx,
                    )
                });
                cx.new(|_| GraphMenuTestRoot { history })
            },
        )
        .expect("open window")
    });

    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.run_until_parked();
    let root = cx
        .update(|window, _| window.root::<GraphMenuTestRoot>().flatten())
        .expect("the history test root is the window root");
    let history = root.read_with(&cx, |root, _| root.history.clone());

    let header = cx
        .debug_bounds("history-graph-header")
        .expect("the graph header was not drawn");
    let position = header.center();
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            1,
            "right-clicking the graph header did not open a menu"
        );
    });

    // Item 0 sits 20 px below the menu's top-left corner: the 6 px panel
    // padding plus half of the 28 px first row.
    cx.simulate_click(
        point(position.x + px(40.), position.y + px(20.)),
        Modifiers::default(),
    );
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert!(
            view.collapse,
            "the first menu item did not toggle the idle-lane collapse"
        );
    });
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            0,
            "the menu stayed open after an item was clicked"
        );
    });
}

/// Makes one commit on the repository and returns its full hash.
fn commit(repo: &std::path::Path, file: &str, message: &str) -> String {
    std::fs::write(repo.join(file), message).expect("write the committed file");
    let run = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test User")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test User")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("git prints UTF-8")
    };
    run(&["add", file]);
    run(&["commit", "-q", "-m", message]);
    run(&["rev-parse", "HEAD"]).trim().to_owned()
}

/// Opens the history view as the window root on `repo` and returns it with
/// its visual test context. The view loads on its own background tasks.
fn open_history(
    repo: &crate::test_support::TempRepo,
    cx: &mut gpui::TestAppContext,
) -> (gpui::VisualTestContext, gpui::Entity<HistoryView>) {
    use git_core::GitChoice;
    use gpui::{
        point, size, AppContext, Bounds, VisualTestContext, WindowBackgroundAppearance,
        WindowBounds, WindowDecorations, WindowOptions,
    };

    let git = crate::test_support::git();
    cx.update(ui::init).expect("ui::init");
    cx.update(|cx| bind_history_keys(cx, &crate::settings::Settings::default()));
    let handle = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(960.), px(620.)),
                ))),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |window, cx| {
                let workspace =
                    cx.new(|cx| Workspace::new(None, Ok(git.clone()), GitChoice::Auto, window, cx));
                let history = cx.new(|cx| {
                    HistoryView::open(
                        repo.path().to_path_buf(),
                        Ok(git.clone()),
                        workspace.downgrade(),
                        Rc::new(|_, _, _| {}),
                        true,
                        cx,
                    )
                });
                cx.new(|_| GraphMenuTestRoot { history })
            },
        )
        .expect("open window")
    });
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let root = cx
        .update(|window, _| window.root::<GraphMenuTestRoot>().flatten())
        .expect("the history test root is the window root");
    let history = root.read_with(&cx, |root, _| root.history.clone());
    (cx, history)
}

/// Clicking focuses the list and selects the row; the keyboard then moves
/// the selection, Home/End jump to the ends and Ctrl+C copies the full
/// hash of the selected commit.
#[gpui::test]
fn clicking_then_the_keyboard_selects_rows_and_copies_the_hash(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("history-keys");
    commit(repo.path(), "a.txt", "A");
    let b = commit(repo.path(), "b.txt", "B");
    commit(repo.path(), "c.txt", "C");

    let (mut cx, history) = open_history(&repo, cx);
    assert_eq!(
        history.read_with(&cx, |view, _| view.commit_count()),
        3,
        "the history did not finish loading"
    );

    // Clicking row 2 selects it and gives the list the keyboard.
    let row = cx
        .debug_bounds("history-row-2")
        .expect("the third history row was not drawn");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert_eq!(view.selected, Some(2), "the clicked row is not selected");
    });
    cx.update(|window, cx| {
        assert!(
            history.read(cx).focus.is_focused(window),
            "clicking a row did not focus the history list"
        );
    });

    // ↓ / j move down and clamp at the last row; ↑ / k move back up.
    cx.simulate_keystrokes("up");
    assert_eq!(history.read_with(&cx, |view, _| view.selected), Some(1));
    cx.simulate_keystrokes("j");
    assert_eq!(history.read_with(&cx, |view, _| view.selected), Some(2));
    cx.simulate_keystrokes("j");
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected),
        Some(2),
        "the selection wrapped past the last row"
    );
    cx.simulate_keystrokes("k");
    assert_eq!(history.read_with(&cx, |view, _| view.selected), Some(1));

    // Home / End jump to the loaded ends.
    cx.simulate_keystrokes("home");
    assert_eq!(history.read_with(&cx, |view, _| view.selected), Some(0));
    cx.simulate_keystrokes("end");
    assert_eq!(history.read_with(&cx, |view, _| view.selected), Some(2));

    // Ctrl+C copies the full 40-char hash of the selected commit.
    cx.simulate_keystrokes("home");
    cx.simulate_keystrokes("down");
    // `secondary-c` is Cmd+C on macOS and Ctrl+C elsewhere.
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("Ctrl+C did not write the hash to the clipboard");
    assert_eq!(copied, b, "the clipboard holds the wrong commit hash");
}

/// Right-clicking a row selects it and opens the row menu; its first item
/// copies the row's full hash.
#[gpui::test]
fn right_clicking_a_row_opens_the_row_menu_and_copies_the_hash(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};

    let repo = crate::test_support::TempRepo::new("history-row-menu");
    commit(repo.path(), "a.txt", "A");
    let b = commit(repo.path(), "b.txt", "B");
    commit(repo.path(), "c.txt", "C");

    let (mut cx, history) = open_history(&repo, cx);
    let row = cx
        .debug_bounds("history-row-1")
        .expect("the second history row was not drawn");
    let position = row.center();
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert_eq!(
            view.selected,
            Some(1),
            "the right-clicked row is not selected"
        );
    });
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            1,
            "right-clicking a row did not open the row menu"
        );
    });

    // The commit has no ref, so the last item is "Copy ›": Up selects it,
    // Enter opens it with "Commit hash" highlighted, Enter copies.
    cx.simulate_keystrokes("up enter enter");
    cx.run_until_parked();
    let copied = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("the row menu's Copy > Commit hash did not write the hash");
    assert_eq!(copied, b, "the row menu copied the wrong commit hash");
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            0,
            "the row menu stayed open after its item was clicked"
        );
    });
}

/// Shift+F10 and the Menu key open the selected row's menu below the row
/// and left of the summary; the action closes it and the list keeps focus.
#[gpui::test]
fn shift_f10_opens_the_row_menu_and_focus_returns_to_the_list(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-row-menu-key");
    commit(repo.path(), "a.txt", "A");
    let b = commit(repo.path(), "b.txt", "B");
    commit(repo.path(), "c.txt", "C");

    let (mut cx, history) = open_history(&repo, cx);
    history.update_in(&mut cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        view.select_row(1, cx);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            1,
            "Shift+F10 opened no menu"
        );
    });
    // Menu key: closes with Escape, then opens again.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_keystrokes("menu");
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            1,
            "the Menu key opened no menu"
        );
    });
    // The commit has no ref: Up selects "Copy ›", Enter opens it, Enter copies.
    cx.simulate_keystrokes("up enter enter");
    // The overlay restores focus on the key-up of the Enter that closed it.
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").expect("a valid keystroke"),
    });
    cx.run_until_parked();
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(b.as_str()));
    cx.update(|window, cx| {
        assert_eq!(ui::overlay::layer_count(window, cx), 0);
    });
    history.read_with(&cx, |view, _| {
        assert_eq!(view.selected, Some(1));
    });
    cx.update(|window, cx| {
        let focused = history.read(cx).focus.is_focused(window);
        assert!(focused, "the list lost focus after the submenu action");
    });
}

/// With the selected row scrolled off screen, Shift+F10 scrolls it into
/// view and opens the menu on it, not at the row's last painted position.
#[gpui::test]
fn shift_f10_on_an_offscreen_row_scrolls_it_into_view_first(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-row-menu-offscreen");
    for n in 0..40 {
        commit(repo.path(), &format!("f{n}.txt"), "x");
    }
    let (mut cx, history) = open_history(&repo, cx);
    history.update_in(&mut cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        view.select_row(0, cx);
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("history-row-0").is_some());

    // Scroll the selected row (the newest commit) off the top.
    history.update_in(&mut cx, |view, _, cx| {
        view.scroll.scroll_to_item(39, ScrollStrategy::Bottom);
        cx.notify();
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("history-row-0").is_none(),
        "the row is still on screen; the test needs more commits"
    );
    cx.simulate_keystrokes("shift-f10");
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("history-row-0").is_some(),
        "the selected row was not scrolled into view"
    );
    cx.update(|window, cx| {
        assert_eq!(ui::overlay::layer_count(window, cx), 1, "no menu opened");
    });
}

/// Right-clicking a branch badge opens that branch's own sidebar menu (not
/// the row menu), and its items go to the sidebar action handler.
#[gpui::test]
fn right_clicking_a_branch_badge_opens_the_branch_menu(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};

    let repo = crate::test_support::TempRepo::new("history-badge-menu");
    commit(repo.path(), "a.txt", "A");
    commit(repo.path(), "b.txt", "B");

    let (mut cx, history) = open_history(&repo, cx);
    let seen: Rc<std::cell::RefCell<Vec<SidebarAction>>> = Rc::default();
    let sink = seen.clone();
    history.update(&mut cx, |view, _| {
        view.set_sidebar_action_handler(Rc::new(move |action, _, _| {
            sink.borrow_mut().push(action);
        }));
    });

    let badge = cx
        .debug_bounds("history-badge-menu-0-0")
        .expect("the HEAD badge of the first row was not drawn");
    let position = badge.center();
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert_eq!(
            ui::overlay::layer_count(window, cx),
            1,
            "right-clicking a badge must open exactly one menu"
        );
    });

    // The first enabled item of the HEAD branch's menu (Switch and Merge are
    // off for the current branch) is "Show only commits of main".
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(
        matches!(
            seen.borrow().as_slice(),
            [SidebarAction::ShowBranchCommits(name)] if name == "main"
        ),
        "the badge menu is not the branch's section: {:?}",
        seen.borrow()
    );
}

/// The badge and row menus read the operation the shell hands the History:
/// Merge is offered while idle and disabled while one is stopped.
#[gpui::test]
fn badge_menus_disable_merge_while_an_operation_is_stopped(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-badge-merge");
    commit(repo.path(), "a.txt", "A");

    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, cx| {
        let merge_enabled = |view: &HistoryView, cx: &App| {
            let ctx = view.ref_menu_ctx(cx);
            ref_menus::local_section(&ctx, "side", None)
                .iter()
                .find_map(|entry| match entry {
                    RefMenuEntry::Item(item) if item.label.starts_with("Merge ") => {
                        Some(item.enabled())
                    }
                    _ => None,
                })
        };
        assert_eq!(merge_enabled(view, cx), Some(true));
        view.set_operation(Operation::Merge);
        assert_eq!(merge_enabled(view, cx), Some(false));
    });
}

/// The status only says "No matches" once the whole history was scanned; a
/// running or unfinished scan shows the partial count with a "+".
#[gpui::test]
fn the_search_status_is_partial_until_the_scan_finishes(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-search-status");
    commit(repo.path(), "a.txt", "Alpha");
    commit(repo.path(), "b.txt", "Beta");

    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, _| {
        view.search = Query::parse("zzz");
        view.selected = Some(0);
        // A scan in flight over rows that are not covered yet.
        view.search_matches.clear();
        view.search_scanned = 0;
        view.search_scanning = true;
        assert_eq!(view.search_status().unwrap().as_ref(), "– / 0+");
        // The scan ended, but rows are still unscanned: not "No matches".
        view.search_scanning = false;
        assert_eq!(
            view.search_status().unwrap().as_ref(),
            "– / 0+",
            "unscanned rows are still pending"
        );
        // A match found by a scan that has not covered every row.
        view.search_matches.push(history_search::HistoryMatch {
            row: 0,
            fields: Default::default(),
        });
        assert_eq!(view.search_status().unwrap().as_ref(), "1 / 1+");
        // Every row scanned and no match: only now is "No matches" true.
        view.search_scanned = view.items.len();
        assert_eq!(view.search_status().unwrap().as_ref(), "1 / 1");
        view.search_matches.clear();
        assert_eq!(view.search_status().unwrap().as_ref(), "No matches");
    });
}

/// A row the user picks cancels a pending search jump, so a match from a
/// later page cannot yank the selection; the jump stays armed when the
/// search itself picks the row.
#[gpui::test]
fn a_user_pick_cancels_the_deferred_search_jump(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-search-jump");
    commit(repo.path(), "a.txt", "A");
    commit(repo.path(), "b.txt", "B");

    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, cx| {
        view.search_jump = true;
        view.select_row(1, cx);
        assert!(
            !view.search_jump,
            "a user pick must cancel the deferred search jump"
        );
        view.search_jump = true;
        view.select_row_from_search(0, cx);
        assert!(
            view.search_jump,
            "a search pick must keep the deferred jump armed"
        );
    });
}

/// Retry during the debounce applies the field's text instead of dropping
/// it with the cancelled timer.
#[gpui::test]
fn retry_during_the_debounce_keeps_the_typed_query(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-search-retry");
    commit(repo.path(), "a.txt", "Alpha");
    commit(repo.path(), "b.txt", "Beta");

    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, cx| {
        view.set_search_query("Alpha".to_owned(), cx);
        view.retry(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        history.read_with(&cx, |view, _| view.search_status().map(|s| s.to_string())),
        Some("1 / 1".to_owned()),
        "retry dropped the query typed before the debounce fired"
    );
}

/// The first selection is the HEAD row, even when HEAD is not row 0, and
/// the list does not steal the focus for it.
#[gpui::test]
fn the_initial_selection_is_the_head_row(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-head");
    commit(repo.path(), "a.txt", "A");
    let b = commit(repo.path(), "b.txt", "B");
    // A newer commit on another branch puts HEAD at row 1 of `--all`.
    let git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test User")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test User")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).expect("git prints UTF-8")
    };
    // The initial branch name comes from the user's git configuration.
    let main_branch = git(&["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_owned();
    git(&["checkout", "-q", "-b", "other"]);
    let c = commit(repo.path(), "c.txt", "C");
    git(&["checkout", "-q", &main_branch]);

    let (mut cx, history) = open_history(&repo, cx);
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected),
        Some(1),
        "the initial selection is not the HEAD row"
    );
    history.read_with(&cx, |view, _| {
        assert_eq!(
            view.items[1].commit.id.to_string(),
            b,
            "HEAD is not the row the view selected"
        );
        assert_ne!(view.items[0].commit.id.to_string(), b);
        assert_eq!(view.items[0].commit.id.to_string(), c);
    });
    cx.update(|window, cx| {
        assert!(
            !history.read(cx).focus.is_focused(window),
            "the initial selection stole the focus"
        );
    });
}

fn commit_info(byte: u8) -> CommitInfo {
    CommitInfo {
        id: oid(byte),
        parents: Vec::new(),
        author_name: "Test User".to_owned(),
        author_email: "test@example.com".to_owned(),
        author_time: 0,
        summary: format!("Commit {byte}"),
    }
}

fn history_item(byte: u8) -> Item {
    let commit = commit_info(byte);
    let row = Row {
        id: commit.id,
        column: 0,
        color: 0,
        above: Vec::new(),
        below: Vec::new(),
        width: 1,
        is_tip: true,
        is_merge: false,
    };
    Item {
        commit: Arc::new(commit),
        row: Rc::new(row),
    }
}

/// A page of hand-made rows, one per byte.
fn page(bytes: &[u8]) -> Vec<(CommitInfo, Row<Oid>)> {
    bytes
        .iter()
        .map(|&byte| {
            let item = history_item(byte);
            (commit_info(byte), (*item.row).clone())
        })
        .collect()
}

/// Opens a history, picks its second commit and starts a reload whose real
/// walk is stopped, so the test delivers the pages. Returns the oid of the
/// picked commit.
fn reload_without_walk(
    cx: &mut gpui::TestAppContext,
    name: &str,
) -> (gpui::VisualTestContext, gpui::Entity<HistoryView>, Oid) {
    let repo = crate::test_support::TempRepo::new(name);
    commit(repo.path(), "a.txt", "A");
    commit(repo.path(), "b.txt", "B");
    let (mut cx, history) = open_history(&repo, cx);
    let picked = history.update(&mut cx, |view, cx| {
        view.select_row(1, cx);
        let picked = view.items[1].commit.id;
        view.retry(cx);
        view.stop_tasks();
        assert_eq!(view.pending_selection, Some(picked));
        assert!(view.pending_rows);
        picked
    });
    (cx, history, picked)
}

/// A reload keeps the selection when the commit arrives on a later page,
/// at its row in the whole list.
#[gpui::test]
fn a_reload_restores_the_selection_from_the_second_page(cx: &mut gpui::TestAppContext) {
    let (mut cx, history, picked) = reload_without_walk(cx, "history-restore-page");
    history.update(&mut cx, |view, cx| {
        view.append(page(&[1, 2]), cx);
        assert_eq!(view.selected, None);
        assert_eq!(view.pending_selection, Some(picked));
        let mut second = page(&[3]);
        let mut wanted = commit_info(4);
        wanted.id = picked;
        second.push((wanted, (*history_item(4).row).clone()));
        view.append(second, cx);
        assert_eq!(view.selected, Some(3));
        assert_eq!(view.pending_selection, None);
    });
}

/// A reload whose walk no longer brings the commit drops the selection.
#[gpui::test]
fn a_reload_drops_the_selection_of_a_gone_commit(cx: &mut gpui::TestAppContext) {
    let (mut cx, history, _) = reload_without_walk(cx, "history-restore-gone");
    history.update(&mut cx, |view, cx| {
        view.append(page(&[1, 2]), cx);
        view.append(page(&[3]), cx);
        view.finish(view.generation, Ok(()), cx);
        assert_eq!(view.pending_selection, None);
        assert_eq!(view.selected, Some(0));
        assert!(!view.user_selected);
    });
}

/// Each page is searched only in its own rows.
#[gpui::test]
fn a_later_page_does_not_search_earlier_rows(cx: &mut gpui::TestAppContext) {
    let (mut cx, history, _) = reload_without_walk(cx, "history-restore-own-rows");
    history.update(&mut cx, |view, cx| {
        view.append(page(&[1, 2]), cx);
        view.pending_selection = Some(oid(2));
        view.append(page(&[3]), cx);
        assert_eq!(view.pending_selection, Some(oid(2)));
        assert_eq!(view.selected, None);
    });
}

/// A pending reveal rides along until a later page brings the commit; the
/// page scan then finds it, clears the reveal and reports its row.
#[test]
fn a_pending_reveal_is_applied_when_a_later_page_brings_the_commit() {
    let mut pending = PendingReveal::default();
    let mut items = vec![history_item(1), history_item(2)];
    pending.set(oid(3));
    // The first page does not hold it: the reveal stays pending.
    assert_eq!(pending.check(&items, 0), None);
    assert_eq!(pending.oid(), Some(oid(3)));

    items.push(history_item(3));
    items.push(history_item(4));
    assert_eq!(pending.check(&items, 2), Some(2));
    assert_eq!(pending.oid(), None);
    // Applied once: the next page does not re-select it.
    assert_eq!(pending.check(&items, 4), None);
}

/// The per-page lookup only scans the rows that just arrived, never the
/// rows already on screen.
#[test]
fn a_pending_reveal_only_scans_the_new_rows() {
    let mut pending = PendingReveal::default();
    let items = vec![history_item(1), history_item(2), history_item(3)];
    pending.set(oid(1));
    assert_eq!(pending.check(&items, 2), None);
    assert_eq!(pending.oid(), Some(oid(1)));
}

/// The sidebar's reveal selects a loaded commit and keeps the keyboard
/// focus where it is (the sidebar's), instead of focusing the list.
#[gpui::test]
fn reveal_commit_selects_a_loaded_commit_without_focusing_the_list(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-reveal");
    let a = commit(repo.path(), "a.txt", "A");
    commit(repo.path(), "b.txt", "B");
    commit(repo.path(), "c.txt", "C");

    let (mut cx, history) = open_history(&repo, cx);
    // Newest first: row 2 is the oldest commit.
    let target = history.read_with(&cx, |view, _| view.items[2].commit.id);
    assert_eq!(target.to_string(), a);
    history.update(&mut cx, |view, cx| view.reveal_commit(target, cx));
    history.read_with(&cx, |view, _| {
        assert_eq!(
            view.selected,
            Some(2),
            "the revealed commit is not selected"
        );
        assert!(view.user_selected, "a reveal must count as a user pick");
        assert!(
            view.pending_reveal.oid().is_none(),
            "a loaded commit must not stay pending"
        );
    });
    cx.update(|window, cx| {
        assert!(
            !history.read(cx).focus.is_focused(window),
            "the reveal stole the keyboard focus from the sidebar"
        );
    });
}

/// A user pick or a search jump replaces the pending reveal, so a later
/// page cannot yank the selection back.
#[gpui::test]
fn a_user_pick_clears_the_pending_reveal(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-reveal-pick");
    commit(repo.path(), "a.txt", "A");
    commit(repo.path(), "b.txt", "B");

    let (mut cx, history) = open_history(&repo, cx);
    let missing = oid(0x99);
    history.update(&mut cx, |view, cx| {
        view.pending_reveal.set(missing);
        view.select_row(0, cx);
        assert!(
            view.pending_reveal.oid().is_none(),
            "a user pick must clear the pending reveal"
        );
        view.pending_reveal.set(missing);
        view.select_row_from_search(1, cx);
        assert!(
            view.pending_reveal.oid().is_none(),
            "a search jump must clear the pending reveal"
        );
    });
}
fn git_in(repo: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `main`: c1, then `feat` (f1, f2) forks off, main goes on (m1), merges
/// `feat` with a merge commit and adds m2. Returns the merge commit's hash.
fn branch_filter_repo(name: &str) -> (crate::test_support::TempRepo, String) {
    let repo = crate::test_support::TempRepo::new(name);
    let path = repo.path();
    git_in(path, &["checkout", "-q", "-B", "main"]);
    commit(path, "c1", "c1");
    git_in(path, &["checkout", "-q", "-b", "feat"]);
    commit(path, "f1", "f1");
    commit(path, "f2", "f2");
    git_in(path, &["checkout", "-q", "main"]);
    commit(path, "m1", "m1");
    git_in(
        path,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            "Merge branch 'feat'",
            "feat",
        ],
    );
    commit(path, "m2", "m2");
    // The merge commit is m2's parent.
    let parent = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "HEAD~1"])
        .output()
        .expect("git runs");
    assert!(parent.status.success());
    (
        repo,
        String::from_utf8_lossy(&parent.stdout).trim().to_owned(),
    )
}

fn summaries(history: &HistoryView) -> Vec<String> {
    history
        .rows()
        .iter()
        .map(|item| item.commit.summary.to_string())
        .collect()
}

/// A branch off main lists its own commits down to the fork point, flags
/// the fork row, and knows the merge that brought it into main.
#[gpui::test]
fn a_feature_branch_filter_stops_at_the_fork_point(cx: &mut gpui::TestAppContext) {
    let (repo, merge) = branch_filter_repo("branch-filter-feature");
    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, cx| {
        view.set_branch_filter(Some("feat".to_owned()), cx)
    });
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert_eq!(view.branch_filter(), Some("feat"));
        assert_eq!(summaries(view), ["f2", "f1", "c1"]);
        let rows = view.branch_rows.as_ref().expect("the filter is on");
        let fork = rows.fork.expect("the branch has a fork point");
        let fork_row = view.rows().iter().find(|item| item.commit.id == fork);
        assert_eq!(fork_row.expect("fork row").commit.summary, "c1");
        let (into, main) = rows.merged_into.clone().expect("feat is merged");
        assert_eq!(into.to_string(), merge);
        assert_eq!(main, "main");
        assert!(rows.merged_from.is_empty());
        // The first row is selected, at the top.
        assert_eq!(view.selected, Some(0));
    });
}

/// The main line keeps its merge commits, each flagged with the branch it
/// brought in and drawn as a merge; it has no fork point or merged-into.
#[gpui::test]
fn the_main_line_filter_flags_merges_with_their_branch(cx: &mut gpui::TestAppContext) {
    let (repo, merge) = branch_filter_repo("branch-filter-main");
    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, cx| {
        view.set_branch_filter(Some("main".to_owned()), cx)
    });
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert_eq!(summaries(view), ["m2", "Merge branch 'feat'", "m1", "c1"]);
        let rows = view.branch_rows.as_ref().expect("the filter is on");
        assert!(rows.fork.is_none() && rows.merged_into.is_none());
        let merged: Vec<(String, &String)> = rows
            .merged_from
            .iter()
            .map(|(id, from)| (id.to_string(), from))
            .collect();
        assert_eq!(merged, [(merge.clone(), &"feat".to_owned())]);
        // The merge keeps its hollow dot though only one parent is listed.
        let merge_row = view
            .rows()
            .iter()
            .find(|item| item.commit.id.to_string() == merge)
            .expect("merge row");
        assert!(merge_row.row.is_merge);
    });
}

/// Esc on the focused list clears the filter; a branch that is gone shows
/// the empty state's rows (none) instead of failing.
#[gpui::test]
fn escape_clears_the_branch_filter(cx: &mut gpui::TestAppContext) {
    let (repo, _) = branch_filter_repo("branch-filter-esc");
    let (mut cx, history) = open_history(&repo, cx);
    history.update(&mut cx, |view, cx| {
        view.set_branch_filter(Some("nope".to_owned()), cx)
    });
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert!(matches!(
            view.branch_rows.as_ref().map(|rows| &rows.state),
            Some(DayState::Ready)
        ));
        assert!(view.rows().is_empty());
    });
    history.update(&mut cx, |view, cx| {
        view.set_branch_filter(Some("feat".to_owned()), cx)
    });
    cx.run_until_parked();
    let focus = history.read_with(&cx, |view, _| view.list_focus());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert!(view.branch_filter().is_none(), "Esc left the filter on");
        assert_eq!(view.commit_count(), 6);
    });
}

/// The day and branch filters replace each other, and the branch filter
/// clears the search.
#[gpui::test]
fn the_day_and_branch_filters_are_exclusive(cx: &mut gpui::TestAppContext) {
    let (repo, _) = branch_filter_repo("branch-filter-exclusive");
    let (mut cx, history) = open_history(&repo, cx);
    let today = days_today();
    history.update(&mut cx, |view, cx| {
        view.set_search_query("m1".to_owned(), cx);
        view.set_day_filter(
            Some(DayFilter {
                day: today,
                me: None,
            }),
            cx,
        );
    });
    cx.run_until_parked();
    history.read_with(&cx, |view, _| assert!(view.day_filter().is_some()));

    history.update(&mut cx, |view, cx| {
        view.set_branch_filter(Some("feat".to_owned()), cx)
    });
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert!(
            view.day_filter().is_none(),
            "the branch filter kept the day"
        );
        assert_eq!(view.branch_filter(), Some("feat"));
        assert_eq!(view.search_query(), "", "the branch filter kept the search");
    });

    history.update(&mut cx, |view, cx| {
        view.set_day_filter(
            Some(DayFilter {
                day: today,
                me: None,
            }),
            cx,
        )
    });
    cx.run_until_parked();
    history.read_with(&cx, |view, _| {
        assert!(
            view.branch_filter().is_none(),
            "the day filter kept the branch"
        );
        assert!(view.day_filter().is_some());
    });
}

/// Today's local calendar day, the day the test commits were made on.
fn days_today() -> i32 {
    let now = unix_now() as i64;
    // Commits land within seconds of now; the local offset is ignored,
    // which only matters within hours of local midnight, and then the day
    // filter is merely empty — the test checks exclusivity, not its rows.
    (now / 86_400) as i32
}
