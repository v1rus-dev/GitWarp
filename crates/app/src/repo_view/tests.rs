use super::*;
use gpui::px;

#[test]
fn full_message_text_is_the_raw_message() {
    let details = CommitDetails {
        id: Oid::from_hex(&"a".repeat(40)).unwrap(),
        parents: Vec::new(),
        author_name: String::new(),
        author_email: String::new(),
        author_time: 0,
        committer_name: String::new(),
        committer_email: String::new(),
        committer_time: 0,
        // `%s` joins the wrapped first paragraph into one line.
        summary: "A long subject wrapped over two lines".to_owned(),
        body: "Body".to_owned(),
        message: "A long subject wrapped\nover two lines\n\nBody".to_owned(),
    };
    assert_eq!(
        full_message_text(&details),
        "A long subject wrapped\nover two lines\n\nBody"
    );
}

/// Builds the real window (the workspace frame around the repository
/// view) in a test window and returns the bounds of the sidebar filter.
fn sidebar_filter_bounds(cx: &mut gpui::TestAppContext) -> gpui::Bounds<Pixels> {
    use gpui::{
        point, size, Bounds, VisualTestContext, WindowBackgroundAppearance, WindowBounds,
        WindowDecorations, WindowOptions,
    };

    cx.update(ui::init).expect("ui::init");
    let handle = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1600.), px(1000.)),
                ))),
                // The app always asks for client-side decorations.
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |window, cx| {
                cx.new(|cx| {
                    crate::workspace::Workspace::new(
                        Some(PathBuf::from("/nonexistent")),
                        Err(Arc::new(Error::PathNotFound {
                            path: PathBuf::from("/nonexistent"),
                        })),
                        git_core::GitChoice::Auto,
                        window,
                        cx,
                    )
                })
            },
        )
        .expect("open window")
    });
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.run_until_parked();
    cx.debug_bounds("sidebar-filter")
        .expect("the sidebar filter was not drawn")
}

#[gpui::test]
fn the_sidebar_filter_spans_the_sidebar(cx: &mut gpui::TestAppContext) {
    let bounds = sidebar_filter_bounds(cx);
    // The sidebar is 240 wide with a 1px right border and 10px padding
    // on each side of the filter area.
    assert_eq!(
        f32::from(bounds.size.width),
        SIDEBAR_WIDTH_DEFAULT - 1. - 20.,
        "the filter field collapsed instead of spanning the sidebar"
    );
    assert_eq!(f32::from(bounds.size.height), 26.);
}

#[test]
fn toolbar_keeps_the_window_controls_visible_at_every_width() {
    // Inter 13px, generously rounded up per character: the prototype's own
    // measurement is 51px for "gitwarp" (7.3px/char). Wide (CJK) characters
    // take 13px.
    fn text(label: &str) -> f32 {
        label
            .chars()
            .map(|c| match c as u32 {
                0..=0x7f => 8.,
                // Accented Latin and Cyrillic run a little wider than ASCII.
                0x80..=0x2e7f => 9.,
                _ => 13.,
            })
            .sum()
    }
    // Every item at its worst case, in the same terms as the toolbar;
    // `labels_width` is the summed width of the seven toolbar labels.
    fn needed(layout: ToolbarLayout, labels_width: f32) -> f32 {
        let name_item = |name: Option<f32>| {
            let name = name.unwrap_or(0.);
            2. * layout.item_pad + 14. + 6. + name + 6. + 12.
        };
        // Button: 8px padding each side, 14px icon, 6px gap; the segment adds
        // 10px padding each side, 14px icon, 6px gap and a 1px border.
        let labelled = 4. * (16. + 14. + 6.) + 3. * (20. + 14. + 6.) + 2.;
        let controls = if layout.labels {
            labelled + labels_width
        } else {
            // Icon-only tool buttons are 28 wide (`Button` squares them), and
            // three 34px icon segments plus the border.
            112. + 104.
        };
        // The worktree button: icon, name, the warning dot (6px + gap),
        // chevron.
        let worktree_item = if layout.worktree_button {
            6. + name_item(layout.worktree_name) + layout.gap
        } else {
            0.
        };
        let fixed = 26. // sidebar toggle
            + name_item(layout.repo_name)
            + name_item(layout.branch_name)
            + worktree_item
            + 9. // separator
            + controls
            + 26. // settings
            + 104.; // window controls
        fixed + layout.search_min + 2. * layout.padding + 12. * layout.gap
    }
    let labels_width = |lang: &str| -> f32 {
        TOOLBAR_LABELS
            .iter()
            .map(|key| text(&ui::i18n::t_in(lang, key)))
            .sum()
    };

    // Every language, not just English: `t_in` reads the catalogs without
    // touching the process-wide active language.
    for lang in ui::i18n::LANGUAGES {
        let extra = label_extra_width(lang, text);
        let labels = labels_width(lang);
        for width in [
            620., 699., 700., 760., 839., 840., 869., 870., 1000., 1200., 1340., 1419., 1420.,
            1459., 1460., 1579., 1580., 1600., 1700., 1800., 2000.,
        ] {
            let layout = toolbar_layout(width, extra);
            // The client-side frame keeps a 10px shadow band and a 1px border
            // on each side.
            let content = width - 22.;
            assert!(
                needed(layout, labels) <= content,
                "{lang}: toolbar overflows at {width}: needs {} of {content}",
                needed(layout, labels)
            );
        }
    }
}

#[test]
fn longer_labels_move_the_labelled_steps_up_and_english_keeps_its_own() {
    assert_eq!(label_extra_width("en", |t| t.chars().count() as f32), 0.);
    let extra = label_extra_width("fr", |t| t.chars().count() as f32);
    assert!(extra > 0.);
    assert!(toolbar_layout(1460., 0.).labels);
    assert!(!toolbar_layout(1460., extra).labels);
    assert!(toolbar_layout(1460. + extra, extra).labels);
    assert_eq!(toolbar_layout(1580., 0.).repo_name, Some(140.));
    assert_eq!(toolbar_layout(1580., extra).repo_name, Some(96.));
}

#[test]
fn toolbar_steps_hide_labels_and_names_in_order() {
    assert!(toolbar_layout(1600., 0.).labels);
    assert!(toolbar_layout(1460., 0.).labels);
    assert!(!toolbar_layout(1459., 0.).labels);
    assert_eq!(toolbar_layout(1579., 0.).repo_name, Some(96.));
    assert!(!toolbar_layout(1200., 0.).labels);
    assert_eq!(toolbar_layout(1600., 0.).repo_name, Some(140.));
    assert_eq!(toolbar_layout(1200., 0.).repo_name, Some(96.));
    assert_eq!(toolbar_layout(1080., 0.).repo_name, Some(96.));
    assert_eq!(toolbar_layout(1000., 0.).repo_name, Some(64.));
    assert_eq!(toolbar_layout(900., 0.).repo_name, Some(64.));
    assert_eq!(toolbar_layout(899., 0.).repo_name, None);
    assert_eq!(toolbar_layout(810., 0.).repo_name, None);
    assert_eq!(toolbar_layout(810., 0.).branch_name, Some(64.));
    assert_eq!(toolbar_layout(809., 0.).branch_name, None);
    assert_eq!(toolbar_layout(650., 0.).search_min, 60.);
    assert_eq!(toolbar_layout(650., 0.).padding, 6.);
    assert_eq!(toolbar_layout(760., 0.).search_min, 96.);
    assert_eq!(toolbar_layout(1200., 0.).search_min, 150.);
    assert!(!toolbar_layout(900., 0.).search_kbd);
    assert!(!toolbar_layout(1200., 0.).search_kbd);
    assert!(toolbar_layout(1600., 0.).search_kbd);
    assert_eq!(toolbar_layout(1200., 0.).gap, 6.);
    assert_eq!(toolbar_layout(800., 0.).gap, 4.);
    assert_eq!(toolbar_layout(1200., 0.).item_pad, 8.);
    assert_eq!(toolbar_layout(800., 0.).item_pad, 7.);
}

#[test]
fn the_worktree_button_loses_its_name_then_the_button_as_the_bar_narrows() {
    assert_eq!(toolbar_layout(1600., 0.).worktree_name, Some(96.));
    assert_eq!(toolbar_layout(1200., 0.).worktree_name, Some(64.));
    assert_eq!(toolbar_layout(899., 0.).worktree_name, None);
    assert!(toolbar_layout(740., 0.).worktree_button);
    assert!(!toolbar_layout(739., 0.).worktree_button);
    assert!(!toolbar_layout(620., 0.).worktree_button);
}

#[test]
fn dock_defaults_to_right_only_on_wide_windows() {
    assert_eq!(resolve_dock(None, 1400.), Dock::Right);
    assert_eq!(resolve_dock(None, 1399.), Dock::Bottom);
    assert_eq!(resolve_dock(Some(Dock::Bottom), 1600.), Dock::Bottom);
    assert_eq!(resolve_dock(Some(Dock::Right), 800.), Dock::Right);
}

#[test]
fn details_size_is_clamped_to_the_dock() {
    assert_eq!(dock_default(Dock::Bottom), 340.);
    assert_eq!(dock_default(Dock::Right), 640.);
    assert_eq!(clamp_details(100., Dock::Bottom), 220.);
    assert_eq!(clamp_details(999., Dock::Bottom), 560.);
    assert_eq!(clamp_details(999., Dock::Right), 900.);
    assert_eq!(clamp_details(f32::NAN, Dock::Right), 640.);
}

#[test]
fn right_docked_details_never_take_over_half_the_pane() {
    // The live bug: 1270 px with a 420 px sidebar and a 900 px panel left
    // the history pane ~200 px. Half the space right of the sidebar is
    // 425 px.
    assert_eq!(effective_details_width(900., 1270., 420.), 425.);
    assert_eq!(details_width_limit(1270., 420.), 425.);
    // A stored 640 px panel still fits on a wide window.
    assert_eq!(effective_details_width(640., 1600., 240.), 640.);
    assert_eq!(details_width_limit(1600., 240.), 680.);
    // On a tiny window the 220 px minimum beats the half rule.
    assert_eq!(effective_details_width(900., 500., 300.), 220.);
    assert_eq!(details_width_limit(500., 300.), 220.);
}

#[test]
fn the_bottom_dock_is_capped_to_half_the_window_height() {
    // A stored 560 in an 800 px window renders at 400.
    assert_eq!(effective_details_height(560., 800.), 400.);
    // A tall window keeps the stored size, within the 220–560 range.
    assert_eq!(effective_details_height(300., 1386.), 300.);
    assert_eq!(effective_details_height(900., 1386.), 560.);
    // Never below the minimum.
    assert_eq!(effective_details_height(560., 300.), 220.);
}

#[test]
fn the_sidebar_never_takes_more_than_half_the_window() {
    assert_eq!(sidebar_width_limit(1600.), 800.);
    assert_eq!(sidebar_width_limit(1000.), 500.);
    // The 160 px minimum beats the half rule on a tiny window.
    assert_eq!(sidebar_width_limit(300.), 160.);

    // The stored width stands while it fits in the allowed half.
    assert_eq!(effective_sidebar_width(240., 1600.), 240.);
    assert_eq!(effective_sidebar_width(420., 1000.), 420.);
    // Wider stored values render at half the visible area.
    assert_eq!(effective_sidebar_width(900., 1600.), 800.);
    assert_eq!(effective_sidebar_width(420., 500.), 250.);
    assert_eq!(effective_sidebar_width(420., 300.), 160.);
}

#[test]
fn details_header_keeps_its_height() {
    assert_eq!(DOCK_HEADER, px(34.));
    assert_eq!(ui::metrics::BAR, px(40.));
    assert_eq!(STATUS, px(24.));
}

/// Makes one commit on the repository.
fn commit(repo: &Path, file: &str, message: &str) {
    std::fs::write(repo.join(file), message).expect("write the committed file");
    let run = |args: &[&str]| {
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
    };
    run(&["add", file]);
    run(&["commit", "-q", "-m", message]);
}

/// Opens the repository view as the window root on a real repository and
/// waits for its history to load.
fn open_repository_view(
    repo: &crate::test_support::TempRepo,
    cx: &mut gpui::TestAppContext,
) -> (gpui::VisualTestContext, Entity<RepositoryView>) {
    use gpui::{
        point, size, AppContext, Bounds, VisualTestContext, WindowBackgroundAppearance,
        WindowBounds, WindowDecorations, WindowOptions,
    };

    let git = crate::test_support::git();
    cx.update(ui::init).expect("ui::init");
    cx.update(bind_search_keys);
    let handle = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1400.), px(900.)),
                ))),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |window, cx| {
                let workspace = cx.new(|cx| {
                    Workspace::new(None, Ok(git.clone()), git_core::GitChoice::Auto, window, cx)
                });
                let weak = workspace.downgrade();
                cx.new(|cx| {
                    RepositoryView::new(
                        repo.path().to_path_buf(),
                        Ok(git.clone()),
                        weak,
                        true,
                        window,
                        cx,
                    )
                })
            },
        )
        .expect("open window")
    });
    let mut cx = VisualTestContext::from_window(handle.into(), cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let view = cx
        .update(|window, _| window.root::<RepositoryView>().flatten())
        .expect("the repository view is the window root");
    (cx, view)
}

/// Every interactive git call of the view, the push of the pull request
/// dialog included, names the window the view is in.
#[gpui::test]
fn the_jobs_of_a_view_name_its_window(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("job-window");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    cx.update(|window, cx| {
        cx.set_global(NetworkService::start());
        let origin = JobOrigin {
            repo: None,
            window: Some(window.window_handle().window_id()),
        };
        let origins = |cx: &App| cx.global::<NetworkService>().origins_for_test();
        let view = view.read(cx);

        let env = view.job_environment(HashMap::new(), cx);
        assert!(env.guard.is_some());
        assert_eq!(env.asker.origin_for_test(), &origin);
        assert_eq!(origins(cx), std::slice::from_ref(&origin));
        drop(env);
        assert!(origins(cx).is_empty());

        let push = view
            .prepare_push("origin", "main", cx)
            .expect("the push is prepared");
        assert_eq!(origins(cx), [origin]);
        drop(push);
    });
}

/// The toolbar switch replaces the history pane with the local-changes
/// view and back; the changes view loads the work-tree status.
#[gpui::test]
fn the_view_switch_opens_local_changes(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("view-switch");
    commit(repo.path(), "a.txt", "one\n");
    std::fs::write(repo.path().join("a.txt"), "one\ntwo\n").unwrap();
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_view(ViewMode::Changes, window, cx));
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        assert_eq!(view.view, ViewMode::Changes);
        let changes = view.changes.read(cx);
        assert_eq!(changes.unstaged_count(), 1, "{:?}", changes.status());
    });
    assert!(cx.debug_bounds("changes-view").is_some());
    assert!(
        cx.debug_bounds("changes-unstaged-0").is_some(),
        "the changed file was not drawn"
    );

    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_view(ViewMode::History, window, cx));
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.view, ViewMode::History));
    assert!(cx.debug_bounds("changes-view").is_none());
}

/// The sidebar carries the three view rows; collapsing it moves the
/// switcher into the titlebar, beside the sidebar toggle.
#[gpui::test]
fn the_view_nav_lives_at_the_top_of_the_sidebar(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("view-nav");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    for id in ["view-nav-history", "view-nav-changes", "view-nav-worktrees"] {
        assert!(cx.debug_bounds(id).is_some(), "{id} was not drawn");
    }
    assert!(cx.debug_bounds("view-switch-segment-0").is_none());

    cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_sidebar(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("view-nav-history").is_none());
    assert!(cx.debug_bounds("view-switch-segment-0").is_some());
}

/// The Changes row shows a coloured counter per changed path, and the
/// counters update when the status reloads.
#[gpui::test]
fn the_changes_row_counts_the_changed_paths(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("view-nav-counts");
    commit(repo.path(), "a.txt", "one\n");
    std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
    std::fs::write(repo.path().join("new.txt"), "new\n").unwrap();
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("view-nav-count-added").is_some());
    assert!(cx.debug_bounds("view-nav-count-modified").is_some());
    assert!(cx.debug_bounds("view-nav-count-deleted").is_none());

    std::fs::remove_file(repo.path().join("new.txt")).unwrap();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.changes.update(cx, |changes, cx| changes.refresh(cx));
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("view-nav-count-added").is_none());
    assert!(cx.debug_bounds("view-nav-count-modified").is_some());
}

/// The sidebar draws the stored counters: a redraw counts nothing.
#[gpui::test]
fn redrawing_the_sidebar_does_not_recount_the_changes(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("view-nav-redraw");
    commit(repo.path(), "a.txt", "one\n");
    std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
    let (mut cx, _view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("view-nav-count-modified").is_some());

    let counted = crate::changes_view::count_computations();
    assert!(counted > 0, "the load counted nothing");
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert!(cx.debug_bounds("view-nav-count-modified").is_some());
    assert_eq!(crate::changes_view::count_computations(), counted);
}

/// The Worktrees page replaces the history pane and lists the repository's
/// worktrees; switching back to History removes it.
#[gpui::test]
fn the_worktrees_page_lists_the_worktrees(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktrees-page");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.set_view(ViewMode::Worktrees, window, cx)
        });
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.view, ViewMode::Worktrees));
    assert!(cx.debug_bounds("worktrees-view").is_some());
    assert!(
        cx.debug_bounds("worktree-detail").is_some(),
        "the current worktree's details were not drawn"
    );

    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_view(ViewMode::History, window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("worktrees-view").is_none());
}

/// A commit made in the changes view reloads the history behind it.
#[gpui::test]
fn committing_from_changes_reloads_the_history(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-commit-reload");
    commit(repo.path(), "a.txt", "one\n");
    std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_view(ViewMode::Changes, window, cx));
    });
    cx.run_until_parked();

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.changes.update(cx, |changes, cx| {
                changes.refresh(cx);
                changes.set_message_for_test("feat: two", cx);
            });
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.changes.update(cx, |changes, cx| {
                changes.stage_all(crate::changes_view::Side::Unstaged, cx)
            });
        });
        let _ = window;
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.changes
                .update(cx, |changes, cx| changes.commit(window, cx));
        });
    });
    cx.run_until_parked();

    view.read_with(&cx, |view, cx| {
        let history = view.history.read(cx);
        assert_eq!(history.commit_count(), 2, "the new commit is missing");
        assert_eq!(
            history.selected_commit().expect("HEAD is selected").summary,
            "feat: two"
        );
    });
}

/// Selecting a commit loads its details and changed files into the dock,
/// and clicking another row replaces them.
#[gpui::test]
fn selecting_a_commit_fills_the_details_dock(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("details-panel");
    commit(repo.path(), "a.txt", "one\ntwo\n");
    commit(repo.path(), "b.txt", "three\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    view.read_with(&cx, |view, _| {
        let details = view
            .details
            .details()
            .expect("the selected commit's details did not load");
        assert_eq!(details.summary, "three");
        let files = view
            .details
            .files()
            .expect("the changed files did not load");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "b.txt");
        assert_eq!(
            view.selected_file,
            Some(0),
            "the first file is not selected"
        );
        let DiffState::Loaded(diff) = &view.diff else {
            panic!("the selected file's diff did not load");
        };
        assert!(diff.rows.len() > 1, "the diff has no body rows");
        assert!(diff.rows.iter().any(|row| row.text.contains("three")));
    });
    assert!(
        cx.debug_bounds("details-file-0").is_some(),
        "the changed file row was not drawn"
    );
    assert!(
        cx.debug_bounds("diff-row-0").is_some(),
        "the diff rows were not drawn"
    );

    // Clicking the older row loads that commit instead.
    let row = cx
        .debug_bounds("history-row-1")
        .expect("the second history row was not drawn");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        let details = view
            .details
            .details()
            .expect("the clicked commit's details did not load");
        assert_eq!(details.summary, "one two");
        let files = view
            .details
            .files()
            .expect("the changed files did not load");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "a.txt");
        assert_eq!(view.selected_file, Some(0));
    });
}

/// Clicking a changed file selects it, loads its diff and takes the
/// keyboard: ↑/↓ then move the file selection.
#[gpui::test]
fn the_file_list_selects_files_and_answers_arrow_keys(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("details-files");
    std::fs::write(repo.path().join("a.txt"), "alpha\n").unwrap();
    std::fs::write(repo.path().join("b.txt"), "beta\n").unwrap();
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["add", "-A"])
        .output()
        .expect("git runs");
    assert!(out.status.success());
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["commit", "-q", "-m", "two files"])
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("git runs");
    assert!(out.status.success());

    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(
            view.details.files().map(<[git_core::ChangedFile]>::len),
            Some(2)
        );
        assert_eq!(view.selected_file, Some(0));
    });

    let row = cx
        .debug_bounds("details-file-1")
        .expect("the second changed file was not drawn");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.selected_file, Some(1));
        let DiffState::Loaded(diff) = &view.diff else {
            panic!("the second file's diff did not load");
        };
        assert!(diff.rows.iter().any(|row| row.text.contains("beta")));
    });

    cx.simulate_keystrokes("up");
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(0)));
    cx.simulate_keystrokes("down");
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(1)));
}

/// The details and diff reads that reached the background executor.
fn reads_started(view: &RepositoryView) -> (usize, usize) {
    use std::sync::atomic::Ordering;

    (
        view.details_reads.load(Ordering::SeqCst),
        view.diff_reads.load(Ordering::SeqCst),
    )
}

/// Selections that arrive faster than the reads start leave only the last
/// read to run, and clearing the selection leaves none.
#[gpui::test]
fn superseded_commit_reads_are_dropped(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("details-superseded");
    for index in 0..21 {
        commit(repo.path(), &format!("f{index}.txt"), &format!("c{index}"));
    }
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["rev-list", "HEAD"])
        .output()
        .expect("git runs");
    assert!(out.status.success());
    let oids: Vec<Oid> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| Oid::from_hex(line).expect("an object id"))
        .collect();
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let (details, diffs) = view.read_with(&cx, |view, _| reads_started(view));

    // The newest commit is selected already: the other 20, newest first.
    for &oid in &oids[1..] {
        view.update(&mut cx, |view, cx| {
            view.history
                .update(cx, |history, cx| history.reveal_commit(oid, cx))
        });
    }
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(reads_started(view), (details + 1, diffs + 1));
        assert_eq!(view.details_oid, oids.last().copied());
        assert_eq!(
            view.details
                .details()
                .map(|details| details.summary.as_str()),
            Some("c0")
        );
        let DiffState::Loaded(diff) = &view.diff else {
            panic!("the last commit's diff did not load");
        };
        assert!(diff.rows.iter().any(|row| row.text.contains("c0")));
    });

    let (details, diffs) = view.read_with(&cx, |view, _| reads_started(view));
    view.update(&mut cx, |view, cx| {
        view.start_details(oids[0], cx);
        view.sync_details(None, cx);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(reads_started(view), (details, diffs));
        assert!(matches!(view.details, DetailsState::Empty));
        assert!(matches!(view.diff, DiffState::Empty));
    });
}

#[gpui::test]
fn superseded_file_diff_reads_are_dropped(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("details-files-superseded");
    for index in 0..21 {
        let name = format!("f{index:02}.txt");
        std::fs::write(repo.path().join(name), format!("body {index:02}\n")).unwrap();
    }
    let git = |args: &[&str]| {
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
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "many files"]);
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let (details, diffs) = view.read_with(&cx, |view, _| reads_started(view));

    for index in 1..21 {
        view.update(&mut cx, |view, cx| view.select_file(index, cx));
    }
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(reads_started(view), (details, diffs + 1));
        let DiffState::Loaded(diff) = &view.diff else {
            panic!("the last file's diff did not load");
        };
        assert!(diff.rows.iter().any(|row| row.text.contains("body 20")));
    });
}

/// Opens a repository whose only commit changes `FILES` files, so the
/// changed-file list is much taller than its pane.
fn open_with_many_files(
    name: &str,
    cx: &mut gpui::TestAppContext,
) -> (
    crate::test_support::TempRepo,
    gpui::VisualTestContext,
    Entity<RepositoryView>,
) {
    let repo = crate::test_support::TempRepo::new(name);
    for index in 0..FILES {
        let name = format!("f{index:03}.txt");
        std::fs::write(repo.path().join(name), format!("body {index:03}\n")).unwrap();
    }
    let git = |args: &[&str]| {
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
        assert!(out.status.success(), "git {args:?} failed");
    };
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "many files"]);
    let (cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(
            view.details.files().map(<[git_core::ChangedFile]>::len),
            Some(FILES)
        );
    });
    (repo, cx, view)
}

const FILES: usize = 1000;

/// The bounds of a file row, if it was drawn inside the list's viewport.
fn shown_file_row(cx: &mut gpui::VisualTestContext, index: usize) -> Option<gpui::Bounds<Pixels>> {
    let list = cx
        .debug_bounds("details-files-list")
        .expect("the file list was not drawn");
    // `debug_bounds` takes a static selector.
    let selector: &'static str = Box::leak(format!("details-file-{index}").into_boxed_str());
    cx.debug_bounds(selector)
        .filter(|row| row.top() >= list.top() && row.bottom() <= list.bottom())
}

/// Turns the mouse wheel over the file list, `pixels` downwards.
fn wheel_files(cx: &mut gpui::VisualTestContext, pixels: f32) {
    let list = cx
        .debug_bounds("details-files-list")
        .expect("the file list was not drawn");
    cx.simulate_event(gpui::ScrollEvent {
        position: list.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-pixels))),
        ..Default::default()
    });
    cx.run_until_parked();
}

#[gpui::test]
fn the_file_list_builds_only_the_rows_near_the_viewport(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_with_many_files("details-files-virtual", cx);
    assert!(shown_file_row(&mut cx, 0).is_some());
    assert!(
        cx.debug_bounds("details-file-999").is_none(),
        "a row far below the fold was built"
    );

    view.update(&mut cx, |view, cx| view.select_file(FILES - 1, cx));
    cx.run_until_parked();
    assert!(shown_file_row(&mut cx, FILES - 1).is_some());
}

/// The rows fill the list's width, follow each other without gaps and
/// keep the theme's row height.
#[gpui::test]
fn the_file_rows_keep_their_geometry(cx: &mut gpui::TestAppContext) {
    use ui::ActiveTheme;

    let (_repo, mut cx, _view) = open_with_many_files("details-files-geometry", cx);
    let row_height = cx.update(|_, cx| cx.theme().row_height);
    let list = cx
        .debug_bounds("details-files-list")
        .expect("the file list was not drawn");
    let first = shown_file_row(&mut cx, 0).expect("row 0 is shown");
    let second = shown_file_row(&mut cx, 1).expect("row 1 is shown");

    assert_eq!(first.origin, list.origin);
    assert_eq!(first.size, gpui::size(list.size.width, row_height));
    assert_eq!(second.origin, gpui::point(first.left(), first.bottom()));
    assert_eq!(second.size, first.size);
}

#[gpui::test]
fn end_and_home_show_the_selected_file_row(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_with_many_files("details-files-ends", cx);
    let row = shown_file_row(&mut cx, 1).expect("row 1 is shown");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.selected_file, Some(FILES - 1))
    });
    assert!(shown_file_row(&mut cx, FILES - 1).is_some());

    cx.simulate_keystrokes("home");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(0)));
    assert!(shown_file_row(&mut cx, 0).is_some());
}

#[gpui::test]
fn wheel_scrolled_file_rows_take_clicks_and_open_their_menu(cx: &mut gpui::TestAppContext) {
    use gpui::{Modifiers, MouseButton};

    use ui::ActiveTheme;

    let (_repo, mut cx, view) = open_with_many_files("details-files-wheel", cx);
    // Row 100 lands at the top of the list.
    let row_height = cx.update(|_, cx| cx.theme().row_height);
    wheel_files(&mut cx, f32::from(row_height) * 100.);
    assert!(shown_file_row(&mut cx, 0).is_none());

    let row = shown_file_row(&mut cx, 101).expect("row 101 is shown after the wheel");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(101)));
    let layers = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| ui::overlay::layer_count(window, cx))
    };
    assert_eq!(layers(&mut cx), 0);

    let row = shown_file_row(&mut cx, 103).expect("row 103 is shown");
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(103)));
    assert_eq!(layers(&mut cx), 1, "the file menu did not open");
}

/// The clicked row is gone after the wheel moved it out of view; the list
/// itself must still hold the keyboard.
#[gpui::test]
fn arrow_keys_work_after_the_clicked_file_row_is_scrolled_away(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_with_many_files("details-files-away", cx);
    let row = shown_file_row(&mut cx, 1).expect("row 1 is shown");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    wheel_files(&mut cx, 5200.);
    assert!(shown_file_row(&mut cx, 1).is_none());

    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(2)));
    assert!(shown_file_row(&mut cx, 2).is_some());
    cx.simulate_keystrokes("up");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.selected_file, Some(1)));
}

/// Clicking a parent's short hash selects that commit in the history.
#[gpui::test]
fn clicking_a_parent_hash_selects_that_commit(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("details-parent");
    commit(repo.path(), "a.txt", "one\n");
    commit(repo.path(), "b.txt", "two\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(
            view.details
                .details()
                .map(|details| details.summary.as_str()),
            Some("two")
        );
    });

    let parent = cx
        .debug_bounds("details-parent-0")
        .expect("the parent link was not drawn");
    cx.simulate_click(parent.center(), Modifiers::default());
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        assert_eq!(
            view.details
                .details()
                .map(|details| details.summary.as_str()),
            Some("one"),
            "the parent commit's details did not load"
        );
        assert_eq!(
            view.history
                .read(cx)
                .selected_commit()
                .map(|c| c.summary.clone()),
            Some("one".to_string()),
            "the parent was not selected in the history"
        );
    });
}

/// A repository whose `origin` is on a service with an account gets the
/// Repository / PRs tabs; the PRs tab draws the (cached) requests, and
/// "Create pull request…" opens the dialog on the current branch.
#[gpui::test]
fn a_remote_with_an_account_gets_the_pull_request_panel(cx: &mut gpui::TestAppContext) {
    use forge::api::{PrState, PullRequest, ReviewState};

    let repo = crate::test_support::TempRepo::new("pr-panel");
    commit(repo.path(), "a.txt", "one\n");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(args)
            .output()
            .expect("git runs");
        assert!(out.status.success());
    };
    git(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let mut settings = crate::settings::Settings::default();
    settings.accounts.push(crate::settings::AccountRecord {
        id: "a1".to_owned(),
        kind: "github".to_owned(),
        base_url: "https://github.com".to_owned(),
        login: "mira-k".to_owned(),
        label: "mira-k".to_owned(),
        method: crate::settings::AccountMethod::Token,
        ssh_host: None,
        imported_from: None,
    });
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(None, settings));
    });
    // A fresh list in the shared cache: the panel needs no network.
    let key = "https://github.com|o/r|a1";
    let listing = |numbers: &[u64]| crate::pr_logic::Listing {
        items: numbers
            .iter()
            .map(|&number| PullRequest {
                number,
                title: format!("PR {number}"),
                state: PrState::Open,
                review: ReviewState::None,
                author: "mira-k".to_owned(),
                head_branch: format!("feat/{number}"),
                head_repo_full_name: None,
                base_branch: "main".to_owned(),
                updated_at: 0,
                web_url: String::new(),
            })
            .collect(),
        has_next: false,
        fetched: std::time::Instant::now(),
    };
    {
        let mut cache = crate::pr_logic::cache().lock().unwrap();
        cache.put(key, crate::pr_logic::PrTab::Mine, listing(&[1, 2]));
        cache.put(key, crate::pr_logic::PrTab::All, listing(&[1, 2, 3]));
    }
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    // The tabs exist, the tree is still shown.
    assert!(cx.debug_bounds("sidebar-tabs-segment-0").is_some());
    assert!(cx.debug_bounds("sidebar-tree-node-0").is_some());
    view.update(&mut cx, |view, cx| {
        view.set_sidebar_tab(SidebarTab::PullRequests, cx)
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        let model = view.pr_model.read(cx);
        assert!(model.has_target());
        assert_eq!(model.open_count(), Some(3));
    });
    assert!(cx.debug_bounds("pr-filter-segment-0").is_some());
    assert!(cx.debug_bounds("sidebar-tree-node-0").is_none());

    // "Create pull request…" on the current branch.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.open_create_pr(None, window, cx));
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert!(view.pr_dialog.is_some()));

    // Closing the dialog (here by its own close) clears the view's handle.
    let dialog = view.read_with(&cx, |view, _| view.pr_dialog.clone().unwrap());
    cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.close(window, cx)));
    drop(dialog);
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert!(view.pr_dialog.is_none()));
}

/// Without an account there is nothing to list or create: no tabs.
#[gpui::test]
fn a_remote_without_an_account_has_no_pull_request_tabs(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("pr-no-account");
    commit(repo.path(), "a.txt", "one\n");
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["remote", "add", "origin", "https://github.com/o/r.git"])
        .output()
        .expect("git runs");
    assert!(out.status.success());
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(
            None,
            crate::settings::Settings::default(),
        ));
    });
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("sidebar-tabs-segment-0").is_none());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.open_create_pr(None, window, cx));
    });
    view.read_with(&cx, |view, _| assert!(view.pr_dialog.is_none()));
}

/// The layout toggle switches the pane to side-by-side rows and stores the
/// choice in the settings.
#[gpui::test]
fn the_diff_toggle_switches_to_side_by_side_and_persists(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("details-split");
    commit(repo.path(), "main.rs", "fn main() {}\n");
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(
            None,
            crate::settings::Settings::default(),
        ));
    });
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.diff_layout, DiffLayout::Unified);
    });

    view.update(&mut cx, |view, cx| {
        view.set_diff_layout(DiffLayout::Split, cx)
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.diff_layout, DiffLayout::Split);
        let DiffState::Loaded(diff) = &view.diff else {
            panic!("the diff did not load");
        };
        assert!(!diff.split_rows.is_empty());
        assert_eq!(diff.highlight.language, Some("rust"));
        assert!(
            !diff.highlight.new.is_empty(),
            "the new side was not highlighted"
        );
    });
    assert!(
        cx.debug_bounds("split-row-0").is_some(),
        "the side-by-side rows were not drawn"
    );
    let saved = cx.update(|_, cx| cx.global::<crate::AppSettings>().settings.diff_layout);
    assert_eq!(saved, DiffLayout::Split, "the layout was not persisted");
}

/// Lets the 150 ms search debounce and the background scan finish. The
/// test scheduler does not advance its clock on its own while parked.
fn settle_search(cx: &mut gpui::VisualTestContext) {
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
}

/// Typing a query into the toolbar field jumps the list to the first
/// match; Enter / F3 step forward and Shift+Enter back, both wrapping; Esc
/// clears the field and hands the list the keyboard.
#[gpui::test]
fn the_search_field_jumps_to_matches_and_steps_through_them(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("history-search");
    commit(repo.path(), "a.txt", "Alpha");
    commit(repo.path(), "b.txt", "Beta one");
    commit(repo.path(), "c.txt", "Gamma");
    commit(repo.path(), "d.txt", "Beta two");

    let (mut cx, view) = open_repository_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());
    // Newest first: 0 "Beta two", 1 "Gamma", 2 "Beta one", 3 "Alpha".
    assert_eq!(history.read_with(&cx, |view, _| view.commit_count()), 4);

    let field = cx
        .debug_bounds("toolbar-search")
        .expect("the toolbar search was not drawn");
    cx.simulate_click(field.center(), Modifiers::default());
    cx.run_until_parked();

    // A match below the current selection is selected after the debounce.
    cx.simulate_input("gamma");
    settle_search(&mut cx);
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(1),
        "typing did not jump to the matching row"
    );
    assert_eq!(
        history.read_with(&cx, |view, _| view.search_status().map(|s| s.to_string())),
        Some("1 / 1".to_owned())
    );

    // Esc clears the query, the count disappears and the list gets the
    // keyboard without moving the selection.
    cx.simulate_keystrokes("escape");
    assert_eq!(
        history.read_with(&cx, |view, _| view.search_status()),
        None,
        "Esc did not clear the search"
    );
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(1)
    );
    let text = view.read_with(&cx, |view, app| view.search.read(app).text().to_owned());
    assert!(text.is_empty(), "Esc did not clear the field's text");
    cx.update(|window, app| {
        assert!(
            history.read(app).list_focus().is_focused(window),
            "Esc did not focus the history list"
        );
    });

    // Two matches, and the selection is on row 1 ("Gamma"), so the first
    // match at or after it is row 2.
    cx.simulate_click(field.center(), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_input("beta");
    settle_search(&mut cx);
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(2)
    );
    assert_eq!(
        history.read_with(&cx, |view, _| view.search_status().map(|s| s.to_string())),
        Some("2 / 2".to_owned())
    );

    cx.simulate_keystrokes("enter");
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(0),
        "Enter did not wrap to the first match"
    );
    assert_eq!(
        history.read_with(&cx, |view, _| view.search_status().map(|s| s.to_string())),
        Some("1 / 2".to_owned())
    );
    cx.simulate_keystrokes("enter");
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(2)
    );
    cx.simulate_keystrokes("shift-enter");
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(0),
        "Shift+Enter did not wrap back to the first match"
    );
    cx.simulate_keystrokes("f3");
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(2),
        "F3 did not step to the next match"
    );

    // ↓ keeps the selection and gives the list the keyboard.
    cx.simulate_keystrokes("down");
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(2)
    );
    cx.update(|window, app| {
        assert!(
            history.read(app).list_focus().is_focused(window),
            "↓ did not focus the history list"
        );
    });
}

/// Enter inside the debounce window applies the field's text first, so the
/// step (and the scan's jump) uses the new query, not the previous one's
/// matches.
#[gpui::test]
fn enter_during_the_debounce_applies_the_new_query(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("history-search-debounce");
    commit(repo.path(), "a.txt", "Alpha");
    commit(repo.path(), "b.txt", "Beta one");
    commit(repo.path(), "c.txt", "Gamma");
    commit(repo.path(), "d.txt", "Beta two");

    let (mut cx, view) = open_repository_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());
    let field = cx
        .debug_bounds("toolbar-search")
        .expect("the toolbar search was not drawn");
    cx.simulate_click(field.center(), Modifiers::default());
    cx.run_until_parked();

    // Apply "beta": it matches rows 0 and 2, and the jump selects row 0,
    // the first match at or after the initial selection.
    cx.simulate_input("beta");
    settle_search(&mut cx);
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(0)
    );

    // A new query followed by Enter before the debounce fires must search
    // "alpha" (row 3), not step over the old "beta" matches.
    cx.simulate_keystrokes("escape");
    cx.simulate_click(field.center(), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_input("alpha");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        history.read_with(&cx, |view, _| view.selected_row()),
        Some(3),
        "Enter inside the debounce did not apply the new query"
    );
    assert_eq!(
        history.read_with(&cx, |view, _| view.search_status().map(|s| s.to_string())),
        Some("1 / 1".to_owned())
    );
}
/// The history row's "Create branch here…" opens the dialog, and its
/// primary button creates the branch and switches to it.
#[gpui::test]
fn the_create_branch_dialog_creates_and_switches(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("branch-dialog");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    let oid = view
        .read_with(&cx, |view, cx| view.head_oid(cx))
        .expect("the history loaded HEAD");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let card = view.card_for(oid, cx);
            view.handle_history_action(crate::ref_ops::RefAction::CreateBranch(card), window, cx);
        });
    });
    cx.run_until_parked();

    let dialog = view
        .read_with(&cx, |view, _| view.ref_dialog.clone())
        .expect("the branch dialog opened");
    dialog.update(&mut cx, |dialog, cx| {
        dialog.set_name_for_test("feat/two", cx)
    });
    cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| dialog.submit_for_test(window, cx));
    });
    cx.run_until_parked();
    cx.run_until_parked();

    let repo = git_core::Repo::open(crate::test_support::git(), repo.path()).unwrap();
    assert!(repo
        .refs()
        .unwrap()
        .iter()
        .any(|r| r.name == "feat/two" && r.kind == git_core::RefKind::LocalBranch));
    match repo.head().unwrap() {
        Head::Branch { name, .. } => assert_eq!(name, "feat/two"),
        Head::Detached(_) => panic!("creating a branch left a detached HEAD"),
    }
    assert_eq!(
        std::fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "one\n"
    );
}

/// The toolbar's Stash button stashes every local change.
#[gpui::test]
fn the_stash_button_saves_local_changes(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("stash-button");
    commit(repo.path(), "a.txt", "one\n");
    std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.stash_changes(window, cx));
    });
    cx.run_until_parked();
    cx.run_until_parked();

    let repo = git_core::Repo::open(crate::test_support::git(), repo.path()).unwrap();
    assert_eq!(repo.stashes().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(repo.root().join("a.txt")).unwrap(),
        "one\n"
    );
}

/// A checkout-like ref operation re-reads HEAD and the refs without
/// walking the log: the rows, the selection and the scroll stay, and only
/// the HEAD badge moves.
#[gpui::test]
fn a_sidebar_checkout_moves_head(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("sidebar-checkout");
    commit(repo.path(), "a.txt", "one\n");
    let oid = git_core::Repo::open(crate::test_support::git(), repo.path())
        .unwrap()
        .head_commit()
        .unwrap()
        .unwrap()
        .id;
    git_core::Repo::open(crate::test_support::git(), repo.path())
        .unwrap()
        .create_branch("feature", oid, false)
        .unwrap();

    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let history = view.read_with(&cx, |view, _| view.history());
    let (rows, selected, generation, meta_version) = history.read_with(&cx, |history, _| {
        assert!(matches!(history.state(), LoadState::Loaded));
        assert_eq!(
            history.selected_oid(),
            Some(oid),
            "the HEAD row is not selected"
        );
        (
            history.commit_count(),
            history.selected_row(),
            history.load_generation(),
            history.meta_version(),
        )
    });
    assert_eq!(
        history.read_with(&cx, |history, _| history.head_badge(oid).map(str::to_owned)),
        Some("main".to_owned())
    );

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.run_sidebar_action(
                crate::sidebar::SidebarAction::CheckoutBranch("feature".into()),
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    cx.update(crate::confirm_dialog::confirm_last_for_test);
    cx.run_until_parked();
    cx.run_until_parked();

    let repo = git_core::Repo::open(crate::test_support::git(), repo.path()).unwrap();
    match repo.head().unwrap() {
        Head::Branch { name, .. } => assert_eq!(name, "feature"),
        Head::Detached(_) => panic!("checkout left a detached HEAD"),
    }
    history.read_with(&cx, |history, _| {
        assert!(
            matches!(history.state(), LoadState::Loaded),
            "the checkout restarted the load: {:?}",
            history.state()
        );
        assert_eq!(
            history.commit_count(),
            rows,
            "the checkout changed the rows"
        );
        assert_eq!(
            history.selected_row(),
            selected,
            "the checkout lost the selection"
        );
        assert_eq!(history.selected_oid(), Some(oid));
        assert_eq!(
            history.load_generation(),
            generation,
            "the checkout walked the log again"
        );
        assert!(
            history.meta_version() > meta_version,
            "the checkout did not re-read HEAD and the refs"
        );
        assert_eq!(
            history.head_badge(oid),
            Some("feature"),
            "the HEAD badge did not move to the checked-out branch"
        );
    });
}

/// Every ref dialog is classified deliberately: checkout-like ones refresh
/// the refs, the rest keep the full history walk.
#[test]
fn only_ref_moving_dialogs_skip_the_history_walk() {
    let card = CommitCard::bare(Oid::from_hex(&"a".repeat(40)).unwrap());
    let cases = [
        (
            RefDialogKind::CreateBranch { card: card.clone() },
            RefChange::RefsOnly,
        ),
        (
            RefDialogKind::CreateTag { card: card.clone() },
            RefChange::RefsOnly,
        ),
        (
            RefDialogKind::RenameBranch {
                old: "old".to_owned(),
            },
            RefChange::RefsOnly,
        ),
        (
            RefDialogKind::RenameTag {
                old: "v1".to_owned(),
            },
            RefChange::History,
        ),
        (RefDialogKind::Remote { editing: None }, RefChange::History),
        (
            RefDialogKind::Reset { card: card.clone() },
            RefChange::History,
        ),
        (
            RefDialogKind::DeleteBranch {
                name: "gone".to_owned(),
                force: false,
            },
            RefChange::History,
        ),
        (
            RefDialogKind::DeleteTag {
                name: "v1".to_owned(),
            },
            RefChange::History,
        ),
        (
            RefDialogKind::RemoveRemote {
                name: "origin".to_owned(),
            },
            RefChange::History,
        ),
        (
            RefDialogKind::DropStash {
                index: 0,
                label: "stash@{0}".to_owned(),
            },
            RefChange::History,
        ),
        (
            RefDialogKind::CherryPick { card: card.clone() },
            RefChange::History,
        ),
        (RefDialogKind::Revert { card }, RefChange::History),
        (
            RefDialogKind::RenameWorktree {
                from: PathBuf::from("/tmp/wt"),
            },
            RefChange::History,
        ),
    ];
    for (kind, expected) in cases {
        assert_eq!(ref_change_for_dialog(&kind), expected, "{kind:?}");
    }
}

/// Clicks the sidebar row with `key` so the tree holds the keyboard.
fn click_sidebar_row(cx: &mut gpui::VisualTestContext, view: &Entity<RepositoryView>, key: &str) {
    let index = view
        .update(cx, |view, cx| {
            view.tree_nodes(&RemoteDisplays::new(), cx)
                .iter()
                .position(|node| node.key.as_ref() == key)
        })
        .unwrap_or_else(|| panic!("no sidebar row {key}"));
    // `debug_bounds` wants a `'static` name; a leak in a test is harmless.
    let name: &'static str = Box::leak(format!("sidebar-tree-node-{index}").into_boxed_str());
    let row = cx
        .debug_bounds(name)
        .expect("the sidebar row was not drawn");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

fn branch_names(repo: &crate::test_support::TempRepo) -> Vec<String> {
    git_core::Repo::open(crate::test_support::git(), repo.path())
        .unwrap()
        .refs()
        .unwrap()
        .into_iter()
        .filter(|r| r.kind == git_core::RefKind::LocalBranch)
        .map(|r| r.name)
        .collect()
}

fn repo_with_feature_branch(name: &str) -> crate::test_support::TempRepo {
    let repo = crate::test_support::TempRepo::new(name);
    commit(repo.path(), "a.txt", "one\n");
    let git = crate::test_support::git();
    let repo_handle = git_core::Repo::open(git, repo.path()).unwrap();
    let oid = repo_handle.head_commit().unwrap().unwrap().id;
    repo_handle.create_branch("feature", oid, false).unwrap();
    repo
}

/// F2 on a focused sidebar branch row opens the Rename dialog.
#[gpui::test]
fn f2_on_a_sidebar_branch_row_opens_rename(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-f2");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    click_sidebar_row(&mut cx, &view, "local:feature");

    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    let dialog = view
        .read_with(&cx, |view, _| view.ref_dialog.clone())
        .expect("F2 did not open the rename dialog");
    dialog.update(&mut cx, |dialog, cx| {
        dialog.set_name_for_test("renamed", cx)
    });
    cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| dialog.submit_for_test(window, cx));
    });
    cx.run_until_parked();
    cx.run_until_parked();
    let names = branch_names(&repo);
    assert!(names.iter().any(|n| n == "renamed"), "{names:?}");
    assert!(!names.iter().any(|n| n == "feature"), "{names:?}");
}

/// Enter on a focused sidebar branch row checks the branch out.
#[gpui::test]
fn enter_on_a_sidebar_branch_row_checks_it_out(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-enter");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    click_sidebar_row(&mut cx, &view, "local:feature");

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(crate::confirm_dialog::confirm_last_for_test);
    cx.run_until_parked();
    cx.run_until_parked();
    let repo = git_core::Repo::open(crate::test_support::git(), repo.path()).unwrap();
    match repo.head().unwrap() {
        Head::Branch { name, .. } => assert_eq!(name, "feature"),
        Head::Detached(_) => panic!("Enter left a detached HEAD"),
    }
}

/// B on the focused history list opens "Create branch here…".
#[gpui::test]
fn b_on_the_history_list_opens_create_branch(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("history-b");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.update(|_, cx| {
        crate::history_view::bind_history_keys(cx, &crate::settings::Settings::default());
    });
    cx.run_until_parked();
    let history = view.read_with(&cx, |view, _| view.history());
    cx.update(|window, cx| {
        let focus = history.read(cx).list_focus();
        window.focus(&focus, cx);
    });

    cx.simulate_keystrokes("b");
    cx.run_until_parked();
    let dialog = view
        .read_with(&cx, |view, _| view.ref_dialog.clone())
        .expect("B did not open the create-branch dialog");
    dialog.update(&mut cx, |dialog, cx| dialog.set_name_for_test("from-b", cx));
    cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| dialog.submit_for_test(window, cx));
    });
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(branch_names(&repo).iter().any(|n| n == "from-b"));
}

fn sidebar_builds(cx: &gpui::VisualTestContext, view: &Entity<RepositoryView>) -> usize {
    view.read_with(cx, |view, _| view.sidebar_builds)
}

fn redraw(cx: &mut gpui::VisualTestContext, view: &Entity<RepositoryView>) {
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// The cached node with `key`, as the last frame drew it.
fn cached_node(
    cx: &gpui::VisualTestContext,
    view: &Entity<RepositoryView>,
    key: &str,
) -> Option<ui::TreeNodeData> {
    view.read_with(cx, |view, _| {
        let (_, rows) = view.sidebar_cache.as_ref().expect("the sidebar was built");
        rows.nodes.iter().find(|node| node.key == key).cloned()
    })
}

/// Applies `change`, redraws and asserts that the sidebar was built again.
fn assert_rebuilds(
    cx: &mut gpui::VisualTestContext,
    view: &Entity<RepositoryView>,
    what: &str,
    change: impl FnOnce(&mut RepositoryView, &mut Context<RepositoryView>),
) {
    let before = sidebar_builds(cx, view);
    view.update(cx, |view, cx| {
        change(view, cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(sidebar_builds(cx, view), before + 1, "{what}");
}

#[gpui::test]
fn redrawing_an_unchanged_view_does_not_rebuild_the_sidebar(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-memo-redraw");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let before = sidebar_builds(&cx, &view);
    assert!(before > 0);

    redraw(&mut cx, &view);
    redraw(&mut cx, &view);
    assert_eq!(sidebar_builds(&cx, &view), before);
}

#[gpui::test]
fn each_sidebar_view_input_rebuilds_the_rows(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-memo-inputs");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    assert_rebuilds(&mut cx, &view, "sidebar lists", |view, cx| {
        let mut extras = view.sidebar_extras.clone().expect("the lists loaded");
        extras.stashes.push(git_core::Stash {
            index: 0,
            oid: Oid::from_hex(&"1".repeat(40)).unwrap(),
            message: "On main: parked".to_owned(),
        });
        view.set_sidebar_extras(view.sidebar_generation, extras, cx);
    });
    assert!(cached_node(&cx, &view, "stash:0").is_some());

    assert_rebuilds(&mut cx, &view, "pull request badge", |view, _| {
        let mut hosting = HostingView::default();
        hosting.prs.insert(
            "feature".to_owned(),
            crate::hosting_status::PrBadgeView {
                number: 7,
                state: ui::PrBadgeState::Open,
                review: None,
                text: "#7".into(),
                tooltip: "#7".into(),
            },
        );
        view.hosting_view = Arc::new(hosting);
    });
    let badge = cached_node(&cx, &view, "local:feature").and_then(|node| node.pr);
    assert_eq!(badge.expect("the badge is shown").text.as_ref(), "#7");

    assert_rebuilds(&mut cx, &view, "selection", |view, _| {
        view.selected_node = Some("local:feature".into());
    });
    assert!(cached_node(&cx, &view, "local:feature").unwrap().selected);

    assert_rebuilds(&mut cx, &view, "expansion", |view, _| {
        view.sidebar.toggle("section:local", true);
    });
    assert!(cached_node(&cx, &view, "local:feature").is_none());

    assert_rebuilds(&mut cx, &view, "filter", |view, _| {
        view.filter = "feat".to_owned();
    });
    assert!(cached_node(&cx, &view, "local:feature").is_some());
    assert!(cached_node(&cx, &view, "local:main").is_none());
}

#[gpui::test]
fn new_refs_and_a_moved_head_rebuild_the_sidebar(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-memo-refs");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let history = view.read_with(&cx, |view, _| view.history());

    for (args, key) in [
        (["branch", "later"].as_slice(), "local:later"),
        (["checkout", "-q", "feature"].as_slice(), "local:feature"),
    ] {
        let before = sidebar_builds(&cx, &view);
        run_git(repo.path(), args);
        history.update(&mut cx, |history, cx| history.refresh_refs(cx));
        cx.run_until_parked();
        redraw(&mut cx, &view);
        assert!(sidebar_builds(&cx, &view) > before, "{args:?}");
        assert!(cached_node(&cx, &view, key).is_some(), "{args:?}");
    }
    assert!(cached_node(&cx, &view, "local:feature").unwrap().current);
}

#[gpui::test]
fn a_changed_remote_account_display_rebuilds_the_sidebar(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("sidebar-memo-account");
    commit(repo.path(), "a.txt", "one\n");
    // An unknown host: no public check, so no request leaves the test.
    run_git(
        repo.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://git.example.invalid/o/r.git",
        ],
    );
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    assert!(cached_node(&cx, &view, "remote:origin")
        .unwrap()
        .trailing
        .is_none());

    // The account appears after the lists loaded, so nothing syncs hosting.
    let mut settings = crate::settings::Settings::default();
    settings.accounts.push(crate::settings::AccountRecord {
        id: "a1".to_owned(),
        kind: "gitlab".to_owned(),
        base_url: "https://git.example.invalid".to_owned(),
        login: "mira-k".to_owned(),
        label: "mira-k".to_owned(),
        method: crate::settings::AccountMethod::Token,
        ssh_host: None,
        imported_from: None,
    });
    assert_rebuilds(&mut cx, &view, "remote account display", |_, cx| {
        cx.set_global(crate::AppSettings::new(None, settings));
    });
    let remote = cached_node(&cx, &view, "remote:origin").unwrap();
    assert!(
        remote.tooltip.is_some() && remote.badge.is_some(),
        "{remote:?}"
    );
}

#[gpui::test]
fn as_many_but_other_commits_compute_the_hosts_set_again(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("reach-new-rows");
    commit(repo.path(), "a.txt", "one\n");
    commit(repo.path(), "a.txt", "two\n");
    // An unknown host and no CI status: no request leaves the test.
    run_git(
        repo.path(),
        &[
            "remote",
            "add",
            "origin",
            "https://git.example.invalid/o/r.git",
        ],
    );
    let track = ["update-ref", "refs/remotes/origin/main", "HEAD"];
    run_git(repo.path(), &track);
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    let mut settings = crate::settings::Settings {
        show_ci_status: false,
        ..Default::default()
    };
    settings.accounts.push(crate::settings::AccountRecord {
        id: "a1".to_owned(),
        kind: "gitlab".to_owned(),
        base_url: "https://git.example.invalid".to_owned(),
        login: "mira-k".to_owned(),
        label: "mira-k".to_owned(),
        method: crate::settings::AccountMethod::Token,
        ssh_host: None,
        imported_from: None,
    });
    let oids = |cx: &gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let rows = view.history.read(cx).commits_from(0);
            rows.map(|(id, _)| id).collect::<Vec<_>>()
        })
    };
    view.update(&mut cx, |view, cx| {
        cx.set_global(crate::AppSettings::new(None, settings));
        view.hosting_sync(PrTrigger::Manual, cx);
        view.refresh_reach(cx);
    });
    let old = oids(&cx);
    assert!(view.read_with(&cx, |view, _| view.hosting.on_remote(old[1])));

    // A rewritten tip: the refs are known before the rows are.
    run_git(repo.path(), &["commit", "-q", "--amend", "-m", "rewritten"]);
    run_git(repo.path(), &track);
    let repo_tip = git_core::Repo::open(crate::test_support::git(), repo.path())
        .unwrap()
        .refs()
        .unwrap()
        .into_iter()
        .find(|r| r.name == "origin/main")
        .expect("the tracking ref")
        .target;
    view.update(&mut cx, |view, cx| {
        let target = view.hosting.target.clone();
        assert!(target.is_some(), "the account gives a target");
        view.hosting.retarget(target, Vec::new(), vec![repo_tip]);
        view.refresh_reach(cx);
        view.history.update(cx, |history, cx| history.reload(cx));
    });
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| view.refresh_reach(cx));

    let new = oids(&cx);
    assert_eq!(new.len(), old.len());
    assert_eq!(new[0], repo_tip);
    view.read_with(&cx, |view, _| {
        assert_eq!(view.hosting.remote_tips(), [repo_tip]);
        assert!(view.hosting.on_remote(new[0]) && view.hosting.on_remote(new[1]));
        assert!(!view.hosting.on_remote(old[0]));
    });
}

fn tree_builds(cx: &gpui::VisualTestContext, view: &Entity<RepositoryView>) -> usize {
    view.read_with(cx, |view, cx| view.sidebar_tree.read(cx).builds)
}

/// Redraws until the sidebar tree is reused, so its cache is warm.
fn warm_sidebar_tree(cx: &mut gpui::VisualTestContext, view: &Entity<RepositoryView>) {
    for _ in 0..3 {
        redraw(cx, view);
    }
    let builds = tree_builds(cx, view);
    redraw(cx, view);
    assert_eq!(tree_builds(cx, view), builds, "the cache is not warm");
}

/// Where the last frame drew the sidebar row with `key`. A row scrolled out
/// of the viewport has bounds too.
fn sidebar_row_bounds(
    cx: &mut gpui::VisualTestContext,
    view: &Entity<RepositoryView>,
    key: &str,
) -> Option<gpui::Bounds<Pixels>> {
    let index = view.read_with(cx, |view, _| {
        let (_, rows) = view.sidebar_cache.as_ref().expect("the sidebar was built");
        rows.nodes.iter().position(|node| node.key == key)
    })?;
    // `debug_bounds` wants a `'static` name; a leak in a test is harmless.
    let name: &'static str = Box::leak(format!("sidebar-tree-node-{index}").into_boxed_str());
    cx.debug_bounds(name)
}

fn wheel(cx: &mut gpui::VisualTestContext, position: Point<Pixels>, pixels: f32) {
    cx.simulate_event(gpui::ScrollEvent {
        position,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-pixels))),
        ..Default::default()
    });
    cx.run_until_parked();
}

/// A repository whose folder `topic` holds more branches than the sidebar
/// shows at once, but less than two screens of them.
fn repo_with_many_branches(name: &str) -> crate::test_support::TempRepo {
    let repo = crate::test_support::TempRepo::new(name);
    commit(repo.path(), "a.txt", "one\n");
    for index in 0..30 {
        run_git(repo.path(), &["branch", &format!("topic/b{index:02}")]);
    }
    repo
}

#[gpui::test]
fn activity_outside_the_sidebar_does_not_build_its_tree(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-tree-idle");
    for index in 0..80 {
        run_git(
            repo.path(),
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("commit {index}"),
            ],
        );
    }
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let history = view.read_with(&cx, |view, _| view.history());
    warm_sidebar_tree(&mut cx, &view);
    let builds = tree_builds(&cx, &view);

    for selector in ["history-row-2", "history-row-5", "history-row-3"] {
        let row = cx.debug_bounds(selector).expect("the row was not drawn");
        cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::default());
        cx.run_until_parked();
    }
    assert_eq!(tree_builds(&cx, &view), builds, "hovering History");

    let before = cx.debug_bounds("history-row-5").expect("row 5 is shown");
    wheel(&mut cx, before.center(), 40.);
    let after = cx
        .debug_bounds("history-row-5")
        .expect("row 5 is still shown");
    assert_eq!(
        after.top(),
        before.top() - px(40.),
        "History did not scroll"
    );
    assert_eq!(tree_builds(&cx, &view), builds, "scrolling History");

    for _ in 0..5 {
        history.update(&mut cx, |_, cx| cx.notify());
        cx.run_until_parked();
        redraw(&mut cx, &view);
    }
    assert_eq!(tree_builds(&cx, &view), builds, "redrawing the window");
}

#[gpui::test]
fn typing_a_commit_message_does_not_build_the_sidebar_tree(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-tree-typing");
    std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
    run_git(repo.path(), &["add", "-A"]);
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_view(ViewMode::Changes, window, cx));
    });
    cx.run_until_parked();
    // The message field is the 104 px block above the counters at the
    // bottom left of the page.
    let page = cx
        .debug_bounds("changes-view")
        .expect("the changes view was not drawn");
    cx.simulate_click(
        gpui::point(page.left() + px(80.), page.bottom() - px(80.)),
        gpui::Modifiers::default(),
    );
    // The first key switches the focus modality, which redraws everything.
    cx.simulate_input("t");
    warm_sidebar_tree(&mut cx, &view);

    let builds = tree_builds(&cx, &view);
    cx.simulate_input("yped by hand");
    cx.run_until_parked();
    assert_eq!(tree_builds(&cx, &view), builds);

    // The commit carries the text, so the keys did reach the field.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.changes
                .update(cx, |changes, cx| changes.commit(window, cx));
        });
    });
    cx.run_until_parked();
    assert_eq!(
        repo.run_git(&["log", "-1", "--format=%s"]).trim(),
        "typed by hand"
    );
}

#[gpui::test]
fn changed_sidebar_rows_are_drawn_in_the_first_frame(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-tree-first-frame");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let drawn_rows = |cx: &mut gpui::VisualTestContext| {
        (0..40)
            .filter(|index| {
                let name: &'static str =
                    Box::leak(format!("sidebar-tree-node-{index}").into_boxed_str());
                cx.debug_bounds(name).is_some()
            })
            .count()
    };
    warm_sidebar_tree(&mut cx, &view);
    let rows = drawn_rows(&mut cx);

    for (expanded, expected) in [(true, rows - 2), (false, rows)] {
        warm_sidebar_tree(&mut cx, &view);
        let builds = tree_builds(&cx, &view);
        // One notify of the repository view only: one frame, and nothing
        // tells the tree itself.
        view.update(&mut cx, |view, cx| {
            view.sidebar.toggle("section:local", expanded);
            cx.notify();
        });
        assert_eq!(drawn_rows(&mut cx), expected, "expanded was {expanded}");
        assert_eq!(tree_builds(&cx, &view), builds + 1);
    }
}

#[gpui::test]
fn a_click_on_the_selected_row_brings_the_marker_back(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-tree-marker");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    click_sidebar_row(&mut cx, &view, "local:feature");
    cx.simulate_keystrokes("down");
    warm_sidebar_tree(&mut cx, &view);

    let builds = tree_builds(&cx, &view);
    click_sidebar_row(&mut cx, &view, "local:feature");
    assert!(
        tree_builds(&cx, &view) > builds,
        "the moved marker was not drawn"
    );

    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    let dialog = view
        .read_with(&cx, |view, _| view.ref_dialog.clone())
        .expect("F2 did not open the rename dialog");
    dialog.update(&mut cx, |dialog, cx| {
        dialog.set_name_for_test("renamed", cx)
    });
    cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| dialog.submit_for_test(window, cx));
    });
    cx.run_until_parked();
    assert_eq!(branch_names(&repo), ["main", "renamed"]);
}

#[gpui::test]
fn the_wheel_scrolls_the_cached_sidebar_tree(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_many_branches("sidebar-tree-wheel");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    if !cached_node(&cx, &view, "folder:topic").unwrap().expanded {
        click_sidebar_row(&mut cx, &view, "folder:topic");
    }
    warm_sidebar_tree(&mut cx, &view);

    let viewport = view.read_with(&cx, |view, _| view.sidebar_scroll.bounds());
    let before = sidebar_row_bounds(&mut cx, &view, "local:topic/b05").unwrap();
    wheel(&mut cx, viewport.center(), 30.);
    let after = sidebar_row_bounds(&mut cx, &view, "local:topic/b05").unwrap();
    assert_eq!(after.top(), before.top() - px(30.));
}

#[gpui::test]
fn expanding_a_folder_grows_the_scroll_range(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_many_branches("sidebar-tree-range");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    if cached_node(&cx, &view, "folder:topic").unwrap().expanded {
        click_sidebar_row(&mut cx, &view, "folder:topic");
    }
    cx.update(|window, cx| window.simulate_next_frame(cx));
    warm_sidebar_tree(&mut cx, &view);
    let scroll = view.read_with(&cx, |view, _| view.sidebar_scroll.clone());
    assert_eq!(scroll.max_offset().y, px(0.), "the tree already overflows");

    view.update_in(&mut cx, |view, window, cx| {
        view.toggle_node("folder:topic", false, window, cx);
    });
    let max = scroll.max_offset().y;
    assert!(max > px(0.), "the expanded rows were not laid out");
    assert!(max < scroll.bounds().size.height, "more than a page");

    // The bar is drawn before the tree is laid out, so the grown range
    // reaches it in the second frame.
    assert!(cx.update(|window, cx| window.simulate_next_frame(cx)) > 0);
    let viewport = scroll.bounds();
    cx.simulate_mouse_down(
        viewport.bottom_right() - gpui::point(px(5.), px(2.)),
        MouseButton::Left,
        gpui::Modifiers::default(),
    );
    // A press below the thumb pages down to the end of the drawn range.
    assert_eq!(scroll.offset().y, -max);
}

#[gpui::test]
fn checking_out_a_branch_off_screen_reveals_it(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_many_branches("sidebar-tree-reveal");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    if !cached_node(&cx, &view, "folder:topic").unwrap().expanded {
        click_sidebar_row(&mut cx, &view, "folder:topic");
    }
    warm_sidebar_tree(&mut cx, &view);
    let viewport = view.read_with(&cx, |view, _| view.sidebar_scroll.bounds());
    // `main` follows the folder, so the first frame may have scrolled down:
    // the target is whichever end of the folder is out of sight.
    let shown = |row: gpui::Bounds<Pixels>| {
        row.top() >= viewport.top() && row.bottom() <= viewport.bottom()
    };
    let target = ["topic/b00", "topic/b29"]
        .into_iter()
        .find(|name| {
            let row = sidebar_row_bounds(&mut cx, &view, &format!("local:{name}")).unwrap();
            !shown(row)
        })
        .expect("both ends of the folder are shown");

    run_git(repo.path(), &["checkout", "-q", target]);
    let history = view.read_with(&cx, |view, _| view.history());
    history.update(&mut cx, |history, cx| history.refresh_refs(cx));
    cx.run_until_parked();

    let key = format!("local:{target}");
    assert!(cached_node(&cx, &view, &key).unwrap().current);
    let row = sidebar_row_bounds(&mut cx, &view, &key).unwrap();
    assert!(shown(row), "{row:?} is outside {viewport:?}");
}

#[gpui::test]
fn a_right_click_on_the_cached_tree_opens_the_row_menu(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("sidebar-tree-menu");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    warm_sidebar_tree(&mut cx, &view);
    assert_eq!(
        cx.update(|window, cx| ui::overlay::layer_count(window, cx)),
        0
    );

    let row = sidebar_row_bounds(&mut cx, &view, "local:feature").unwrap();
    cx.simulate_mouse_down(row.center(), MouseButton::Right, gpui::Modifiers::default());
    assert_eq!(
        cx.update(|window, cx| ui::overlay::layer_count(window, cx)),
        1
    );
    view.read_with(&cx, |view, _| {
        assert_eq!(view.selected_node.as_deref(), Some("local:feature"));
    });
}

#[gpui::test]
fn a_click_on_a_badge_of_the_cached_tree_opens_the_popover(cx: &mut gpui::TestAppContext) {
    use forge::api::{PrState, PullRequest, ReviewState};

    let repo = repo_with_feature_branch("sidebar-tree-badge");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| {
        // No target, so the popover asks no service for anything.
        view.hosting.tracked = vec![hosting_status::TrackedBranch {
            local: "feature".to_owned(),
            remote_branch: "feature".to_owned(),
            tip: Oid::from_hex(&"1".repeat(40)).unwrap(),
            remote_tip: None,
        }];
        let request = PullRequest {
            number: 7,
            title: "PR 7".to_owned(),
            state: PrState::Open,
            review: ReviewState::None,
            author: "mira-k".to_owned(),
            head_branch: "feature".to_owned(),
            head_repo_full_name: None,
            base_branch: "main".to_owned(),
            updated_at: 0,
            web_url: String::new(),
        };
        view.hosting
            .finish_prs(Ok(HashMap::from([("feature".to_owned(), request)])), 0);
        view.publish_hosting(cx);
        cx.notify();
    });
    cx.run_until_parked();
    warm_sidebar_tree(&mut cx, &view);

    let index = view.read_with(&cx, |view, _| {
        let (_, rows) = view.sidebar_cache.as_ref().unwrap();
        rows.nodes.iter().position(|node| node.pr.is_some())
    });
    let index = index.expect("the row carries the badge");
    let name: &'static str = Box::leak(format!("sidebar-tree-pr-{index}").into_boxed_str());
    let badge = cx.debug_bounds(name).expect("the badge was not drawn");
    cx.simulate_click(badge.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        let popover = view.pr_popover.as_ref().expect("no popover opened");
        assert_eq!(popover.read(cx).number(), 7);
    });
    assert_eq!(
        cx.update(|window, cx| ui::overlay::layer_count(window, cx)),
        1
    );
}

fn local_ref(name: &str, upstream: Option<&str>, ahead: usize, behind: usize) -> git_core::Ref {
    git_core::Ref {
        full_name: format!("refs/heads/{name}"),
        name: name.to_owned(),
        kind: RefKind::LocalBranch,
        target: Oid::from_hex(&"1".repeat(40)).unwrap(),
        upstream: upstream.map(str::to_owned),
        ahead,
        behind,
        upstream_gone: false,
    }
}

#[test]
fn pull_and_push_tooltips_follow_ahead_and_behind() {
    let head = Head::Branch {
        name: "main".into(),
        target: None,
    };
    let remotes = vec!["origin".to_owned()];
    let hints = |refs: &[git_core::Ref]| network_hints(Some(&head), Some(refs), &remotes);

    let idle = hints(&[local_ref("main", Some("origin/main"), 0, 0)]);
    assert_eq!(idle.pull_tip, "Pull — nothing to pull");
    assert_eq!(idle.push_tip, "Push the current branch");
    assert_eq!((idle.ahead, idle.behind), (0, 0));

    let ahead = hints(&[local_ref("main", Some("origin/main"), 3, 0)]);
    assert_eq!(ahead.push_tip, "Push 3 commits to origin/main");
    assert_eq!(ahead.ahead, 3);

    let behind = hints(&[local_ref("main", Some("origin/main"), 0, 1)]);
    assert_eq!(behind.pull_tip, "Pull 1 commit from origin/main");

    let diverged = hints(&[local_ref("main", Some("origin/main"), 2, 2)]);
    assert_eq!(
        diverged.pull_tip,
        "Pull — branches diverged; fast-forward only"
    );

    let fresh = hints(&[local_ref("main", None, 0, 0)]);
    assert_eq!(fresh.push_tip, "Push and set upstream to origin/main");
    assert_eq!(fresh.ahead, 0);
}

/// Makes one commit authored by `email` at `date` (ISO, UTC).
fn commit_at(repo: &Path, file: &str, message: &str, date: &str, email: &str) {
    std::fs::write(repo.join(file), message).expect("write the committed file");
    let run = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test User")
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_NAME", "Test User")
            .env("GIT_COMMITTER_EMAIL", email)
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["add", file]);
    run(&["commit", "-q", "-m", message]);
}

/// Three commits: two by different authors on 10 March 2026 (noon UTC, so
/// the same local day in nearly every timezone) and one on the 12th. The
/// repository's own `user.email` is the first author.
fn day_filter_repo(name: &str) -> (crate::test_support::TempRepo, i32) {
    let repo = crate::test_support::TempRepo::new(name);
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["config", "user.email", "a@x.io"])
        .status()
        .expect("git runs");
    assert!(status.success());
    commit_at(repo.path(), "a", "c1", "2026-03-10T12:00:00Z", "a@x.io");
    commit_at(repo.path(), "b", "c2", "2026-03-10T13:00:00Z", "b@x.io");
    commit_at(repo.path(), "c", "c3", "2026-03-12T12:00:00Z", "a@x.io");
    (repo, git_core::days_from_civil(2026, 3, 10))
}

/// A day filter narrows the History list to that day's commits (honouring
/// Me / Everyone), and Esc on the focused list clears it again.
#[gpui::test]
fn the_day_filter_lists_one_days_commits_and_escape_clears_it(cx: &mut gpui::TestAppContext) {
    use crate::history_view::DayFilter;
    let (repo, day) = day_filter_repo("day-filter");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let history = view.read_with(&cx, |view, _| view.history.clone());

    history.update(&mut cx, |history, cx| {
        history.set_day_filter(Some(DayFilter { day, me: None }), cx)
    });
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert_eq!(history.day_filter_count(), Some(2));
        // Newest first: the filtered list selects its first row.
        assert_eq!(history.selected_commit().expect("a row").summary, "c2");
    });

    // Me keeps only the repository's own email.
    history.update(&mut cx, |history, cx| {
        history.set_day_filter(
            Some(DayFilter {
                day,
                me: Some("A@X.io".to_owned()),
            }),
            cx,
        )
    });
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert_eq!(history.day_filter_count(), Some(1));
        assert_eq!(history.selected_commit().expect("a row").summary, "c1");
    });

    // A day without commits is an empty list, not the whole history.
    history.update(&mut cx, |history, cx| {
        history.set_day_filter(
            Some(DayFilter {
                day: day + 1,
                me: None,
            }),
            cx,
        )
    });
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert_eq!(history.day_filter_count(), Some(0));
        assert!(history.selected_commit().is_none());
    });

    // Esc with the list focused clears the filter and re-selects HEAD.
    history.update(&mut cx, |history, cx| {
        history.set_day_filter(Some(DayFilter { day, me: None }), cx)
    });
    cx.run_until_parked();
    let focus = history.read_with(&cx, |history, _| history.list_focus());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert!(history.day_filter().is_none(), "Esc left the filter on");
        assert_eq!(history.commit_count(), 3);
        assert_eq!(history.selected_commit().expect("HEAD").summary, "c3");
    });
}

/// The strip counts the repository's days; clicking a day filters to it
/// and clicking it again clears the filter.
#[gpui::test]
fn the_activity_strip_picks_and_unpicks_a_day(cx: &mut gpui::TestAppContext) {
    let (repo, day) = day_filter_repo("strip-pick");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let (strip, history) =
        view.read_with(&cx, |view, _| (view.activity.clone(), view.history.clone()));
    strip.read_with(&cx, |strip, _| assert!(strip.is_ready()));

    // Me is the default author here (user.email is set): c1 and c3 are
    // a@x.io's. They all fall in the last 12 months only while the clock
    // is before March 2027, so only the day pick is checked, not a total.
    strip.update(&mut cx, |strip, cx| strip.pick_day(day, cx));
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        let filter = history.day_filter().expect("the day is filtered");
        assert_eq!(filter.day, day);
        assert_eq!(filter.me.as_deref(), Some("a@x.io"));
        assert_eq!(history.day_filter_count(), Some(1));
    });
    strip.update(&mut cx, |strip, cx| strip.pick_day(day, cx));
    cx.run_until_parked();
    history.read_with(&cx, |history, _| assert!(history.day_filter().is_none()));

    // A day nobody committed on is not pickable.
    strip.update(&mut cx, |strip, cx| strip.pick_day(day + 1, cx));
    cx.run_until_parked();
    history.read_with(&cx, |history, _| assert!(history.day_filter().is_none()));
}

/// When the window is too narrow for the whole grid it scrolls, and it
/// opens (and stays after a resize) at the newest week, not the oldest.
#[gpui::test]
fn the_activity_grid_opens_at_the_newest_week(cx: &mut gpui::TestAppContext) {
    let (repo, _day) = day_filter_repo("strip-scroll-end");
    let (cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let strip = view.read_with(&cx, |view, _| view.activity.clone());
    let scroll = strip.read_with(&cx, |strip, _| strip.scroll_handle());

    cx.simulate_resize(gpui::size(px(560.), px(900.)));
    cx.run_until_parked();
    let max = scroll.max_offset().x;
    assert!(max > px(0.), "the grid should overflow at 560 px");
    assert_eq!(scroll.offset().x, -max, "scroll starts at the newest week");

    // A resize keeps the end while the user did not scroll away.
    cx.simulate_resize(gpui::size(px(480.), px(900.)));
    cx.run_until_parked();
    assert_eq!(scroll.offset().x, -scroll.max_offset().x);
}

fn heatmap_builds(cx: &gpui::VisualTestContext, view: &Entity<RepositoryView>) -> usize {
    view.read_with(cx, |view, cx| view.activity.read(cx).grid_builds(cx))
}

/// Redraws until the heatmap is reused, so its cache is warm.
fn warm_heatmap(cx: &mut gpui::VisualTestContext, view: &Entity<RepositoryView>) {
    for _ in 0..3 {
        redraw(cx, view);
    }
    let builds = heatmap_builds(cx, view);
    redraw(cx, view);
    assert_eq!(heatmap_builds(cx, view), builds, "the cache is not warm");
}

/// The numbers are those of the grid before it was cached.
#[gpui::test]
fn the_cached_activity_grid_keeps_its_place(cx: &mut gpui::TestAppContext) {
    let (repo, _day) = day_filter_repo("grid-place");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();

    for (width, left) in [(1400., -14.), (560., -378.)] {
        cx.simulate_resize(gpui::size(px(width), px(900.)));
        cx.run_until_parked();
        warm_heatmap(&mut cx, &view);
        assert_eq!(
            cx.debug_bounds("activity-heatmap-grid"),
            Some(gpui::Bounds::new(
                gpui::point(px(left), px(122.)),
                gpui::size(px(634.), px(82.)),
            )),
            "at {width} px"
        );
    }
}

#[gpui::test]
fn hovering_and_scrolling_history_does_not_build_the_heatmap(cx: &mut gpui::TestAppContext) {
    let repo = repo_with_feature_branch("grid-idle");
    for index in 0..80 {
        run_git(
            repo.path(),
            &[
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                &format!("commit {index}"),
            ],
        );
    }
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    warm_heatmap(&mut cx, &view);
    let builds = heatmap_builds(&cx, &view);

    for selector in ["history-row-2", "history-row-5", "history-row-3"] {
        let row = cx.debug_bounds(selector).expect("the row was not drawn");
        cx.simulate_mouse_move(row.center(), None, gpui::Modifiers::default());
        cx.run_until_parked();
    }
    let row = cx.debug_bounds("history-row-5").expect("row 5 is shown");
    wheel(&mut cx, row.center(), 40.);
    assert_eq!(heatmap_builds(&cx, &view), builds);
}

#[gpui::test]
fn the_strip_is_notified_only_when_the_day_filter_or_its_count_changes(
    cx: &mut gpui::TestAppContext,
) {
    let (repo, day) = day_filter_repo("grid-notify");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let (strip, history) =
        view.read_with(&cx, |view, _| (view.activity.clone(), view.history.clone()));
    let notified = Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let notified = notified.clone();
        cx.observe(&strip, move |_, _| notified.set(notified.get() + 1))
            .detach();
    });

    for _ in 0..3 {
        history.update(&mut cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    assert_eq!(notified.get(), 0, "an unrelated History change");

    strip.update(&mut cx, |strip, cx| strip.pick_day(day, cx));
    cx.run_until_parked();
    let picked = notified.get();
    assert!(picked > 0, "picking a day");

    history.update(&mut cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(notified.get(), picked, "the filter did not change");

    strip.update(&mut cx, |strip, cx| strip.pick_day(day, cx));
    cx.run_until_parked();
    assert!(notified.get() > picked, "clearing the day");
}

/// Hover and the keyboard cursor live in the grid's own keyed state, so
/// only the grid (and what holds it) is drawn again.
#[gpui::test]
fn hover_and_the_keyboard_cursor_redraw_only_the_grid(cx: &mut gpui::TestAppContext) {
    let (repo, _day) = day_filter_repo("grid-hover");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let grid = cx
        .debug_bounds("activity-heatmap-grid")
        .expect("the grid was not drawn");
    // The Monday of a week near the right end, one row of 12 px per day.
    let cell =
        |week: f32| gpui::point(grid.left() + px(week * 12. + 5.), grid.top() + px(5. + 12.));
    let outside = gpui::point(px(700.), px(600.));
    cx.simulate_mouse_move(outside, None, gpui::Modifiers::default());

    // The selected cell has no hover style, so GPUI itself redraws nothing
    // when the pointer arrives on it.
    let history = view.read_with(&cx, |view, _| view.history.clone());
    let today = view.read_with(&cx, |view, cx| view.activity.read(cx).today());
    // The first column starts on the Monday 52 weeks before today's week;
    // day 0 was a Thursday.
    let start = today - (today + 3).rem_euclid(7) - 52 * 7;
    let selected = start + 35 * 7 + 1;
    history.update(&mut cx, |history, cx| {
        let filter = crate::history_view::DayFilter {
            day: selected,
            me: None,
        };
        history.set_day_filter(Some(filter), cx)
    });
    cx.run_until_parked();
    warm_sidebar_tree(&mut cx, &view);
    warm_heatmap(&mut cx, &view);
    let tree = tree_builds(&cx, &view);
    let builds = heatmap_builds(&cx, &view);
    cx.simulate_mouse_move(cell(35.), None, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(
        heatmap_builds(&cx, &view) > builds,
        "hovering the selected day"
    );
    assert!(cx.debug_bounds("activity-heatmap-tip").is_some());
    assert_eq!(tree_builds(&cx, &view), tree, "hovering the selected day");

    cx.simulate_mouse_move(outside, None, gpui::Modifiers::default());
    history.update(&mut cx, |history, cx| history.set_day_filter(None, cx));
    cx.run_until_parked();
    warm_sidebar_tree(&mut cx, &view);
    warm_heatmap(&mut cx, &view);

    let tree = tree_builds(&cx, &view);
    let mut tips = Vec::new();
    for week in [40., 45.] {
        let builds = heatmap_builds(&cx, &view);
        cx.simulate_mouse_move(cell(week), None, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(heatmap_builds(&cx, &view) > builds, "week {week}");
        tips.push(
            cx.debug_bounds("activity-heatmap-tip")
                .expect("no tooltip on hover"),
        );
    }
    assert_ne!(tips[0], tips[1], "the tooltip did not follow the pointer");
    assert_eq!(tree_builds(&cx, &view), tree, "hovering the grid");

    // A click focuses the grid; a day without commits picks nothing.
    // Far enough from both ends that the ring's tooltip stays centred.
    cx.simulate_click(cell(30.), gpui::Modifiers::default());
    cx.simulate_mouse_move(outside, None, gpui::Modifiers::default());
    // The first key switches the focus modality, which redraws everything.
    cx.simulate_keystrokes("left");
    warm_sidebar_tree(&mut cx, &view);
    warm_heatmap(&mut cx, &view);

    let tree = tree_builds(&cx, &view);
    let builds = heatmap_builds(&cx, &view);
    let before = cx
        .debug_bounds("activity-heatmap-tip")
        .expect("no keyboard ring");
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert!(heatmap_builds(&cx, &view) > builds, "the cursor moved");
    let after = cx
        .debug_bounds("activity-heatmap-tip")
        .expect("no keyboard ring");
    assert_eq!(after.center().x, before.center().x - px(12.));
    assert_eq!(tree_builds(&cx, &view), tree, "moving the cursor");
}

#[gpui::test]
fn new_heatmap_inputs_are_drawn_in_the_first_frame(cx: &mut gpui::TestAppContext) {
    let (repo, day) = day_filter_repo("grid-first-frame");
    commit_at(repo.path(), "old", "c0", "2025-05-05T12:00:00Z", "a@x.io");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let strip = view.read_with(&cx, |view, _| view.activity.clone());

    warm_heatmap(&mut cx, &view);
    let builds = heatmap_builds(&cx, &view);
    commit_at(repo.path(), "d", "c4", "2026-03-12T13:00:00Z", "a@x.io");
    strip.update(&mut cx, |strip, cx| strip.reload(cx));
    cx.run_until_parked();
    assert!(heatmap_builds(&cx, &view) > builds, "a new count");

    type Change = Box<dyn Fn(&mut ActivityStrip, &mut Context<ActivityStrip>)>;
    let changes: [(&str, Change); 3] = [
        ("author", Box::new(|strip, cx| strip.show_everyone(cx))),
        ("year", Box::new(|strip, cx| strip.select_year(2025, cx))),
        (
            "day filter",
            Box::new(move |strip, cx| strip.pick_day(day, cx)),
        ),
    ];
    for (what, change) in changes {
        // Back to a range that holds the day to pick.
        if what == "day filter" {
            strip.update(&mut cx, |strip, cx| strip.select_year(2026, cx));
            cx.run_until_parked();
        }
        warm_heatmap(&mut cx, &view);
        let builds = heatmap_builds(&cx, &view);
        // One update only: one frame, and nothing tells the grid itself.
        strip.update(&mut cx, |strip, cx| change(strip, cx));
        assert_eq!(heatmap_builds(&cx, &view), builds + 1, "{what}");
        cx.run_until_parked();
    }
}

/// Enter on a keyboard-selected day filters History; Esc then clears the
/// filter and the heatmap keeps the focus (a second Enter picks again).
#[gpui::test]
fn escape_after_a_keyboard_pick_clears_the_filter_and_keeps_the_focus(
    cx: &mut gpui::TestAppContext,
) {
    let (repo, day) = day_filter_repo("strip-esc");
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let (strip, history) =
        view.read_with(&cx, |view, _| (view.activity.clone(), view.history.clone()));
    let today = strip.read_with(&cx, |strip, _| strip.today());

    // Tab to the grid: its keyboard ring (and tooltip) shows once it has
    // the focus.
    for _ in 0..60 {
        if cx.debug_bounds("activity-heatmap-tip").is_some() {
            break;
        }
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
    }
    assert!(
        cx.debug_bounds("activity-heatmap-tip").is_some(),
        "Tab never reached the heatmap"
    );

    // End jumps to today; ← steps a week back, ↑ a day back.
    let back = today - day;
    cx.simulate_keystrokes("end");
    for _ in 0..back / 7 {
        cx.simulate_keystrokes("left");
    }
    for _ in 0..back % 7 {
        cx.simulate_keystrokes("up");
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert_eq!(history.day_filter().expect("Enter picked the day").day, day);
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert!(history.day_filter().is_none(), "Esc left the filter on");
    });

    // The focus stayed on the grid: its ring is still drawn, and Enter
    // picks the same day again.
    assert!(
        cx.debug_bounds("activity-heatmap-tip").is_some(),
        "the heatmap lost the focus after Esc"
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    history.read_with(&cx, |history, _| {
        assert!(
            history.day_filter().is_some(),
            "the heatmap lost the focus after Esc"
        );
    });
}

/// The strip starts collapsed when the settings say so, and collapsing it
/// writes the preference back.
#[gpui::test]
fn the_activity_strip_remembers_collapsing(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("strip-collapse");
    // `commit` authors as test@example.com; "Me" counts that email.
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["config", "user.email", "test@example.com"])
        .status()
        .expect("git runs");
    assert!(status.success());
    commit(repo.path(), "a.txt", "one\n");
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(
            None,
            crate::settings::Settings {
                activity_collapsed: true,
                ..crate::settings::Settings::default()
            },
        ));
    });
    let (mut cx, view) = open_repository_view(&repo, cx);
    cx.run_until_parked();
    let strip = view.read_with(&cx, |view, _| view.activity.clone());
    strip.read_with(&cx, |strip, _| {
        assert!(strip.is_collapsed(), "the saved state was ignored");
        assert_eq!(strip.total(), Some(1));
    });

    strip.update(&mut cx, |strip, cx| strip.set_collapsed(false, cx));
    cx.update(|_, cx| {
        assert!(
            !cx.global::<crate::AppSettings>()
                .settings
                .activity_collapsed
        );
    });
}

#[test]
fn the_view_segment_has_a_third_tab_for_worktrees() {
    for (index, view) in [
        (0, ViewMode::History),
        (1, ViewMode::Changes),
        (2, ViewMode::Worktrees),
    ] {
        assert_eq!(view_for_segment(index), view);
        assert_eq!(segment_for_view(view), index);
    }
}

/// A repository with a linked worktree on branch `extra`, opened in a real
/// window. Returns the folder of the linked worktree.
fn open_with_linked_worktree(
    repo: &crate::test_support::TempRepo,
    cx: &mut gpui::TestAppContext,
) -> (
    gpui::VisualTestContext,
    Entity<Workspace>,
    Entity<RepositoryView>,
    PathBuf,
) {
    commit(repo.path(), "a.txt", "one\n");
    let git = crate::test_support::git();
    let linked = repo.path().parent().unwrap().join(format!(
        "{}-linked",
        repo.path().file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&linked);
    let opened = Repo::open(git.clone(), repo.path()).expect("open the repository");
    let tip = match opened.head().expect("read HEAD") {
        Head::Branch {
            target: Some(oid), ..
        }
        | Head::Detached(oid) => oid,
        Head::Branch { target: None, .. } => panic!("no commit"),
    };
    opened
        .create_branch("extra", tip, false)
        .expect("create the branch");
    opened
        .add_worktree(&linked, "extra")
        .expect("add the worktree");

    let (mut cx, workspace) = crate::test_support::open_workspace(git, cx);
    let path = repo.path().to_path_buf();
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_repository(path, window, cx)
        });
    });
    cx.run_until_parked();
    let view = cx.update(|_, cx| {
        workspace
            .read(cx)
            .repository_for_test()
            .expect("the repository is open")
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.set_view(ViewMode::Worktrees, window, cx)
        });
    });
    cx.run_until_parked();
    (cx, workspace, view, linked)
}

/// The Worktrees view replaces the sidebar tree with the worktree panel;
/// History brings the tree back.
#[gpui::test]
fn the_worktrees_view_swaps_the_sidebar_tree_for_the_panel(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktree-panel-swap");
    let (mut cx, _workspace, view, linked) = open_with_linked_worktree(&repo, cx);
    assert!(cx.debug_bounds("worktree-panel").is_some());
    assert!(cx.debug_bounds("sidebar-tree-node-0").is_none());
    // The main worktree is pinned first; the linked one follows.
    assert!(cx.debug_bounds("worktree-row-0").is_some());
    assert!(cx.debug_bounds("worktree-row-1").is_some());
    assert!(cx.debug_bounds("worktree-row-2").is_none());

    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_view(ViewMode::History, window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("worktree-panel").is_none());
    assert!(cx.debug_bounds("sidebar-tree-node-0").is_some());
    let _ = std::fs::remove_dir_all(linked);
}

/// ↑/↓ move and select, Enter switches the window to the selected
/// worktree.
#[gpui::test]
fn arrows_select_and_enter_switches_the_worktree(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktree-panel-enter");
    let (mut cx, workspace, view, linked) = open_with_linked_worktree(&repo, cx);
    let model = view.read_with(&cx, |view, _| view.worktrees_model());
    let selected_branch = |cx: &gpui::VisualTestContext| {
        model.read_with(cx, |model, _| {
            model.selected().and_then(|e| e.branch()).map(str::to_owned)
        })
    };
    let focus = view.read_with(&cx, |view, _| view.worktree_panel_focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    assert_eq!(selected_branch(&cx).as_deref(), Some("main"));

    cx.simulate_keystrokes("down");
    assert_eq!(selected_branch(&cx).as_deref(), Some("extra"));
    cx.simulate_keystrokes("down");
    assert_eq!(
        selected_branch(&cx).as_deref(),
        Some("extra"),
        "stays on the last row"
    );
    cx.simulate_keystrokes("up");
    assert_eq!(selected_branch(&cx).as_deref(), Some("main"));

    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let opened = cx.update(|_, cx| {
        workspace
            .read(cx)
            .repository_for_test()
            .expect("a repository is open")
    });
    let root = opened.read_with(&cx, |view, cx| {
        view.worktrees_model().read(cx).root().to_path_buf()
    });
    assert_eq!(root.canonicalize().unwrap(), linked.canonicalize().unwrap());
    let _ = std::fs::remove_dir_all(linked);
}

/// The worktree panel is a Tab stop, reachable like the branch tree.
#[gpui::test]
fn the_worktree_panel_is_reachable_with_tab(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktree-panel-tab");
    let (mut cx, _workspace, view, linked) = open_with_linked_worktree(&repo, cx);
    let focus = view.read_with(&cx, |view, _| view.worktree_panel_focus.clone());
    let mut reached = false;
    for _ in 0..40 {
        cx.simulate_keystrokes("tab");
        if cx.update(|window, _| focus.is_focused(window)) {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab never reached the worktree panel");
    let _ = std::fs::remove_dir_all(linked);
}

/// The Remove dialog of a dirty worktree has a disabled primary button;
/// it must still own the keyboard: Esc closes it.
#[gpui::test]
fn escape_closes_the_remove_dialog_of_a_dirty_worktree(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktree-remove-esc");
    let (mut cx, _workspace, view, linked) = open_with_linked_worktree(&repo, cx);
    std::fs::write(linked.join("dirty.txt"), "uncommitted").expect("dirty the worktree");
    let model = view.read_with(&cx, |view, _| view.worktrees_model());
    cx.update(|_, cx| model.update(cx, |model, cx| model.reload(cx)));
    cx.run_until_parked();
    let layers = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| ui::overlay::layer_count(window, cx))
    };
    let focus = view.read_with(&cx, |view, _| view.worktree_panel_focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));

    cx.simulate_keystrokes("down delete");
    cx.run_until_parked();
    assert_eq!(
        layers(&mut cx),
        1,
        "Remove should open for a linked worktree"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(layers(&mut cx), 0, "Esc did not close the Remove dialog");
    let _ = std::fs::remove_dir_all(linked);
}

/// `git worktree remove` can fail after the fact (here: the folder turned
/// dirty while the dialog was open): the list is reloaded anyway, so it no
/// longer shows the stale state. Enter on the focused primary button runs it.
#[gpui::test]
fn a_failed_remove_still_reloads_the_worktree_list(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktree-remove-fails");
    let (mut cx, _workspace, view, linked) = open_with_linked_worktree(&repo, cx);
    let model = view.read_with(&cx, |view, _| view.worktrees_model());
    let focus = view.read_with(&cx, |view, _| view.worktree_panel_focus.clone());
    cx.update(|window, cx| window.focus(&focus, cx));
    cx.simulate_keystrokes("down delete");
    cx.run_until_parked();
    assert!(view.read_with(&cx, |view, cx| view.worktrees.read(cx).has_dialog()));
    let dirty = |cx: &gpui::VisualTestContext| {
        // Compared canonically: on macOS git reports the temp folder as /private/var/...
        let linked = linked
            .canonicalize()
            .expect("canonicalize the worktree path");
        model.read_with(cx, |model, _| {
            model
                .entries()
                .iter()
                .find(|entry| entry.path().canonicalize().ok().as_deref() == Some(&*linked))
                .map(|entry| entry.changes.len())
        })
    };
    assert_eq!(dirty(&cx), Some(0), "the worktree starts clean");

    // An untracked file makes plain `git worktree remove` refuse.
    std::fs::write(linked.join("late.txt"), "late").expect("dirty the worktree");
    // Tab: delete-branch box, Cancel, Remove. Enter runs the focused button.
    cx.simulate_keystrokes("tab tab tab enter");
    cx.run_until_parked();
    assert_eq!(
        dirty(&cx),
        Some(1),
        "the list was not reloaded after the failed remove"
    );
    assert!(view.read_with(&cx, |view, cx| view.worktrees.read(cx).has_dialog()));
    let _ = std::fs::remove_dir_all(linked);
}

/// Del opens the Remove dialog for a linked worktree and does nothing on
/// the main one.
#[gpui::test]
fn delete_opens_remove_only_for_a_non_main_worktree(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("worktree-panel-delete");
    let (mut cx, _workspace, view, linked) = open_with_linked_worktree(&repo, cx);
    let model = view.read_with(&cx, |view, _| view.worktrees_model());
    let focus = view.read_with(&cx, |view, _| view.worktree_panel_focus.clone());
    let has_dialog = |cx: &gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| view.worktrees.read(cx).has_dialog())
    };
    cx.update(|window, cx| window.focus(&focus, cx));

    // The main worktree is selected first.
    cx.simulate_keystrokes("delete");
    cx.run_until_parked();
    assert!(!has_dialog(&cx), "the main worktree cannot be removed");

    cx.simulate_keystrokes("down delete");
    cx.run_until_parked();
    model.read_with(&cx, |model, _| {
        assert_eq!(model.selected().and_then(|e| e.branch()), Some("extra"));
    });
    assert!(has_dialog(&cx), "Remove should open for a linked worktree");
    let _ = std::fs::remove_dir_all(linked);
}

#[test]
fn push_after_pull_belongs_only_to_that_pull() {
    assert!(follow_with_push(&Job::Pull, true));
    assert!(!follow_with_push(&Job::Pull, false));
    // Any later job, including a plain pull, must not inherit the intent.
    assert!(!follow_with_push(&Job::Push { branch: None }, true));
    assert!(!follow_with_push(
        &Job::Fetch(FetchOptions::default()),
        true
    ));
}

#[test]
fn only_a_push_of_the_checked_out_branch_offers_pull_then_push() {
    let head = Head::Branch {
        name: "main".to_owned(),
        target: None,
    };
    let push = |branch: Option<&str>| Job::Push {
        branch: branch.map(str::to_owned),
    };
    // The current branch by name, and via the toolbar (`None`): offered.
    for job in [push(Some("main")), push(None)] {
        assert_eq!(
            error_dialog_remedy(&KnownError::PushRejected, &job, Some(&head)),
            Some(true)
        );
    }
    // Another branch, or no branch checked out: the pull would not help.
    assert_eq!(
        error_dialog_remedy(&KnownError::PushRejected, &push(Some("feat")), Some(&head)),
        Some(false)
    );
    assert_eq!(
        error_dialog_remedy(&KnownError::PushRejected, &push(Some("main")), None),
        Some(false)
    );
    assert_eq!(
        error_dialog_remedy(
            &KnownError::PushRejected,
            &Job::Push { branch: None },
            Some(&head)
        ),
        Some(true)
    );
    for job in [
        Job::PushTag {
            remote: "origin".into(),
            tag: "v1".into(),
        },
        Job::PushTags {
            remote: "origin".into(),
        },
        Job::DeleteRemoteBranch {
            remote: "origin".into(),
            branch: "topic".into(),
        },
    ] {
        assert_eq!(
            error_dialog_remedy(&KnownError::PushRejected, &job, Some(&head)),
            Some(false),
            "{job:?} must show the dialog without the pull-then-push remedy"
        );
    }
    assert_eq!(
        error_dialog_remedy(&KnownError::PullNotFastForward, &Job::Pull, Some(&head)),
        Some(false)
    );
    assert_eq!(
        error_dialog_remedy(
            &KnownError::PullNotFastForward,
            &Job::Push { branch: None },
            Some(&head)
        ),
        None
    );
    assert_eq!(
        error_dialog_remedy(
            &KnownError::LocalChangesOverwritten,
            &Job::Pull,
            Some(&head)
        ),
        None
    );
}

fn checkout_failed() -> Error {
    Error::Git {
        command: "checkout",
        code: None,
        stderr: "fatal: checkout refused".into(),
    }
}

#[test]
fn a_failed_switch_restores_the_stashed_changes() {
    let tmp = crate::test_support::TempRepo::new("stash-switch");
    commit(tmp.path(), "seed.txt", "init");
    let file = tmp.path().join("notes.txt");
    std::fs::write(&file, "unsaved").unwrap();
    let repo = git_core::Repo::open(crate::test_support::git(), tmp.path()).unwrap();

    let result = stash_then_checkout(&repo, |_| Err(checkout_failed()));
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "unsaved");
    assert!(
        repo.stashes().unwrap().is_empty(),
        "the stash was not popped after the failed switch"
    );
}

#[test]
fn a_failed_restore_says_the_changes_are_in_the_stash() {
    let tmp = crate::test_support::TempRepo::new("stash-switch-pop-fails");
    commit(tmp.path(), "seed.txt", "init");
    let file = tmp.path().join("notes.txt");
    std::fs::write(&file, "unsaved").unwrap();
    let repo = git_core::Repo::open(crate::test_support::git(), tmp.path()).unwrap();

    let result = stash_then_checkout(&repo, |_| {
        // Recreate the stashed file with other content: popping would
        // overwrite it, so git refuses.
        std::fs::write(&file, "changed again").unwrap();
        Err(checkout_failed())
    });
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains(SWITCH_STASH),
        "the error does not name the stash: {message}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed again");
    assert_eq!(repo.stashes().unwrap().len(), 1);
}

fn fp(head: &str, refs: &[(&str, u8)], index: u64, markers: u16) -> Fingerprint {
    let oid = |n: u8| Oid::from_hex(&format!("{n:02x}").repeat(20)).unwrap();
    Fingerprint {
        head: Some(Head::Branch {
            name: head.to_owned(),
            target: None,
        }),
        refs: refs
            .iter()
            .map(|(n, o)| ((*n).to_owned(), oid(*o)))
            .collect(),
        index: Some((SystemTime::UNIX_EPOCH, index)),
        markers,
    }
}

#[test]
fn decide_reload_compares_fingerprints() {
    let base = fp("main", &[("refs/heads/main", 1)], 10, 0);
    let none = ReloadDecision::default();
    // No baseline yet, or nothing changed: nothing to reload.
    assert_eq!(decide_reload(None, &base), none);
    assert_eq!(decide_reload(Some(&base), &base.clone()), none);
    // Only the index changed (an external `git add`): just Changes.
    assert_eq!(
        decide_reload(Some(&base), &fp("main", &[("refs/heads/main", 1)], 11, 0)),
        ReloadDecision {
            refs: None,
            changes: true
        }
    );
    // Only HEAD moved (checkout of an existing branch): refs, not the log.
    assert_eq!(
        decide_reload(Some(&base), &fp("dev", &[("refs/heads/main", 1)], 10, 0)),
        ReloadDecision {
            refs: Some(RefChange::RefsOnly),
            changes: true
        }
    );
    // An operation started or finished.
    assert_eq!(
        decide_reload(Some(&base), &fp("main", &[("refs/heads/main", 1)], 10, 1)),
        ReloadDecision {
            refs: Some(RefChange::RefsOnly),
            changes: true
        }
    );
    // A moved ref (external commit) and a new ref: the history.
    for refs in [
        &[("refs/heads/main", 2)][..],
        &[("refs/heads/main", 1), ("refs/tags/v1", 1)],
    ] {
        assert_eq!(
            decide_reload(Some(&base), &fp("main", refs, 10, 0)),
            ReloadDecision {
                refs: Some(RefChange::History),
                changes: true
            }
        );
    }
}

#[test]
fn fetch_is_due_after_a_minute() {
    let now = Instant::now();
    let min = Duration::from_secs(60);
    assert!(fetch_due(None, now, min));
    assert!(!fetch_due(Some(now), now + Duration::from_secs(59), min));
    assert!(fetch_due(Some(now), now + min, min));
}

/// Activation ticks a fetch only when the background fetch is on and the
/// last fetch is old enough. The test repository has no remote, so the
/// fetch itself does nothing and touches no network.
#[gpui::test]
fn activation_fetches_only_when_due_and_enabled(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("activation-fetch");
    commit(repo.path(), "a.txt", "one\n");
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(
            None,
            crate::settings::Settings {
                background_fetch: false,
                ..crate::settings::Settings::default()
            },
        ));
    });
    let (mut cx, view) = open_repo_view(&repo, cx);
    let activate = |cx: &mut gpui::VisualTestContext| {
        let ticked = cx.update(|_, cx| view.update(cx, |view, cx| view.fetch_on_activation(cx)));
        cx.run_until_parked();
        ticked
    };
    assert!(!activate(&mut cx), "disabled in the settings");
    cx.update(|_, cx| crate::update_settings(cx, |settings| settings.background_fetch = true));
    assert!(activate(&mut cx), "enabled and never fetched");
    assert!(view.read_with(&cx, |view, _| view.last_fetch.is_some()));
    assert!(!activate(&mut cx), "fetched a moment ago");
    view.update(&mut cx, |view, _| {
        view.last_fetch = Some(Instant::now() - Duration::from_secs(61));
    });
    assert!(activate(&mut cx), "the last fetch is over a minute old");
}

#[test]
fn a_check_waits_for_an_in_flight_baseline_and_never_discards_it() {
    assert_eq!(check_start(true, true), CheckStart::Skip);
    assert_eq!(check_start(true, false), CheckStart::Skip);
    assert_eq!(check_start(false, true), CheckStart::Defer);
    assert_eq!(check_start(false, false), CheckStart::Run);
    // Newest check wins; one that overlapped a re-baseline is redone, not applied and
    // not dropped (dropping it would lose an outside change made meanwhile).
    assert_eq!(check_outcome(2, 3, 5, 5), CheckOutcome::Discard);
    assert_eq!(check_outcome(3, 3, 5, 6), CheckOutcome::Rerun);
    assert_eq!(check_outcome(3, 3, 5, 5), CheckOutcome::Apply);
}

#[test]
fn a_resumed_view_waits_out_the_fetch_interval() {
    let now = Instant::now();
    let interval = Duration::from_secs(600);
    assert_eq!(
        first_fetch_delay(None, now, interval),
        BACKGROUND_FETCH_FIRST,
        "never fetched: the short first delay"
    );
    assert_eq!(
        first_fetch_delay(Some(now - Duration::from_secs(60)), now, interval),
        Duration::from_secs(540),
        "fetched a minute ago: the rest of the interval"
    );
    assert_eq!(
        first_fetch_delay(Some(now - Duration::from_secs(601)), now, interval),
        BACKGROUND_FETCH_FIRST,
        "already due: the short first delay"
    );
    assert_eq!(
        first_fetch_delay(Some(now - Duration::from_secs(599)), now, interval),
        BACKGROUND_FETCH_FIRST,
        "due within the short delay"
    );
}

#[test]
fn throttle_helper_limits_to_once_per_interval() {
    let now = Instant::now();
    let min = Duration::from_secs(2);
    assert!(fetch_due(None, now, min));
    assert!(!fetch_due(
        Some(now),
        now + Duration::from_millis(1999),
        min
    ));
    assert!(fetch_due(Some(now), now + min, min));
}

/// Opens `repo` in the real window and waits for the history and the
/// Changes status to load.
fn open_repo_view(
    repo: &crate::test_support::TempRepo,
    cx: &mut gpui::TestAppContext,
) -> (gpui::VisualTestContext, Entity<RepositoryView>) {
    let (mut cx, workspace) = crate::test_support::open_workspace(crate::test_support::git(), cx);
    let path = repo.path().to_path_buf();
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_repository(path, window, cx)
        });
    });
    cx.run_until_parked();
    let view = cx.update(|_, cx| {
        workspace
            .read(cx)
            .repository_for_test()
            .expect("the repository is open")
    });
    (cx, view)
}

/// Runs `git` in `repo`, panicking on failure.
fn run_git(repo: &Path, args: &[&str]) {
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

#[test]
fn the_cached_remote_rule_matches_git_core() {
    for (name, remotes, expected) in [
        (
            "remote-origin",
            &["alpha", "origin"][..],
            Some("origin".to_owned()),
        ),
        (
            "remote-other",
            &["zeta", "alpha"][..],
            Some("alpha".to_owned()),
        ),
        ("remote-none", &[][..], None),
    ] {
        let temp = crate::test_support::TempRepo::new(name);
        for remote in remotes {
            run_git(temp.path(), &["remote", "add", remote, "../nowhere"]);
        }
        let repo = git_core::Repo::open(crate::test_support::git(), temp.path()).unwrap();
        let cached = network_ops::default_remote_of(&repo.remotes().unwrap()).map(str::to_owned);
        assert_eq!(cached, expected, "{name}");
        assert_eq!(
            cached,
            git_core::network::default_remote(&repo).unwrap(),
            "{name}"
        );
    }
}

/// A repository with one commit and an `origin` remote, opened.
fn open_tag_repo(
    name: &str,
    cx: &mut gpui::TestAppContext,
) -> (
    crate::test_support::TempRepo,
    gpui::VisualTestContext,
    Entity<RepositoryView>,
) {
    let repo = crate::test_support::TempRepo::new(name);
    commit(repo.path(), "a.txt", "one\n");
    run_git(repo.path(), &["remote", "add", "origin", "../nowhere"]);
    let (cx, view) = open_repo_view(&repo, cx);
    (repo, cx, view)
}

fn open_tag_dialog(
    view: &mut RepositoryView,
    window: &mut Window,
    cx: &mut Context<RepositoryView>,
) {
    let oid = view.head_oid(cx).expect("the history loaded HEAD");
    let card = view.card_for(oid, cx);
    view.open_ref_dialog(RefDialogKind::CreateTag { card }, window, cx);
}

fn offered_remote(cx: &gpui::VisualTestContext, view: &Entity<RepositoryView>) -> Option<String> {
    let dialog = view
        .read_with(cx, |view, _| view.ref_dialog.clone())
        .expect("the tag dialog opened");
    dialog.read_with(cx, |dialog, _| {
        dialog.push_remote_for_test().map(str::to_owned)
    })
}

#[gpui::test]
fn the_tag_dialog_offers_the_cached_remote_at_once(cx: &mut gpui::TestAppContext) {
    let (repo, mut cx, view) = open_tag_repo("tag-cached-remote", cx);
    assert!(view.read_with(&cx, |view, _| view.sidebar_extras.is_some()));
    // Behind the view's back: a git read would now answer `moved`.
    run_git(repo.path(), &["remote", "rename", "origin", "moved"]);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| open_tag_dialog(view, window, cx));
    });
    assert_eq!(offered_remote(&cx, &view).as_deref(), Some("origin"));
}

#[gpui::test]
fn the_tag_dialog_waits_for_the_remote_while_the_lists_load(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_tag_repo("tag-read-remote", cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sidebar_extras = None;
            open_tag_dialog(view, window, cx);
        });
    });
    assert!(view.read_with(&cx, |view, _| view.ref_dialog.is_none()));
    cx.run_until_parked();
    assert_eq!(offered_remote(&cx, &view).as_deref(), Some("origin"));
}

#[gpui::test]
fn a_late_remote_does_not_cover_another_dialog(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_tag_repo("tag-under-dialog", cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sidebar_extras = None;
            open_tag_dialog(view, window, cx);
            view.open_merge_dialog("main".to_owned(), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(view.read_with(&cx, |view, _| view.ref_dialog.is_none()));
    cx.update(|window, cx| assert_eq!(ui::overlay::layer_count(window, cx), 1));
}

#[gpui::test]
fn a_late_remote_does_not_replace_a_newer_dialog(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_tag_repo("tag-superseded", cx);
    let newer = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sidebar_extras = None;
            open_tag_dialog(view, window, cx);
            view.open_ref_dialog(RefDialogKind::Remote { editing: None }, window, cx);
            view.ref_dialog.clone().expect("the remote dialog opened")
        })
    });
    cx.run_until_parked();
    let current = view.read_with(&cx, |view, _| view.ref_dialog.clone());
    assert_eq!(
        current.map(|dialog| dialog.entity_id()),
        Some(newer.entity_id())
    );
}

/// A commit made in a terminal while the window is open shows up when the
/// window becomes active again.
#[gpui::test]
fn an_external_commit_appears_on_window_activation(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("external-commit");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 1);

    run_git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    cx.update(|window, cx| view.update(cx, |view, cx| view.on_window_activated(window, cx)));
    cx.run_until_parked();
    assert_eq!(
        history.read_with(&cx, |h, _| h.commit_count()),
        2,
        "the commit made outside the app did not appear after activation"
    );
}

/// A view resumed while a bulk job runs in it checks for outside changes
/// when the job ends, not never.
#[gpui::test]
fn a_view_resumed_during_a_bulk_job_checks_when_it_ends(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-bulk-check");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 1);

    cx.update(|window, cx| view.update(cx, |view, cx| view.park(window, cx)));
    run_git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    view.update(&mut cx, |view, cx| view.set_bulk_running(true, cx));
    cx.update(|window, cx| view.update(cx, |view, cx| view.resume(window, cx)));
    cx.run_until_parked();
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 1);

    view.update(&mut cx, |view, cx| view.set_bulk_running(false, cx));
    cx.run_until_parked();
    assert_eq!(
        history.read_with(&cx, |h, _| h.commit_count()),
        2,
        "the commit made while parked never appeared"
    );
}

fn commit_count(view: &Entity<RepositoryView>, cx: &gpui::VisualTestContext) -> usize {
    view.read_with(cx, |view, cx| view.history.read(cx).commit_count())
}

fn outside_commit(repo: &Path) {
    run_git(repo, &["commit", "-q", "--allow-empty", "-m", "two"]);
}

#[gpui::test]
fn a_view_resumed_during_a_background_fetch_checks_when_it_ends(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-fetch-check");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);

    view.update(&mut cx, |view, cx| {
        view.background_fetch_tick(cx);
        assert!(view.background_fetch_running);
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.park(window, cx)));
    outside_commit(repo.path());
    cx.update(|window, cx| view.update(cx, |view, cx| view.resume(window, cx)));
    cx.run_until_parked();
    assert_eq!(commit_count(&view, &cx), 2);
}

/// Makes the view run a `sh` script for git, cut off from the developer's
/// git and SSH settings, that runs `on_fetch` before a fetch.
#[cfg(unix)]
fn use_scripted_git(
    repo: &Path,
    view: &Entity<RepositoryView>,
    cx: &mut gpui::VisualTestContext,
    on_fetch: &str,
) {
    let script = repo.join(".git/scripted-git");
    write_script(
        &script,
        &format!(
            "export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1\n\
                 unset GIT_SSH GIT_SSH_COMMAND\n\
                 for a; do\n\
                 if [ \"$a\" = fetch ]; then\n{on_fetch}\nbreak\nfi\n\
                 done\n\
                 exec git \"$@\""
        ),
    );
    let git = git_core::Git::resolve(git_core::GitChoice::Custom(script))
        .expect("the script answers --version")
        .git;
    view.update(cx, |view, _| view.git = Ok(Arc::new(git)));
}

/// Writes an executable `sh` script. A shell writes it: a write handle in
/// this process could leak into a child of a parallel test and make running
/// it fail with ETXTBSY.
#[cfg(unix)]
fn write_script(path: &Path, body: &str) {
    let out = std::process::Command::new("sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod +x "$1""#, "sh"])
        .arg(path)
        .arg(format!("#!/bin/sh\n{body}\n"))
        .output()
        .expect("sh runs");
    assert!(out.status.success(), "{out:?}");
}

/// A fetch whose ssh never answers is cancelled once it has been silent for
/// the limit, and the watcher signal held meanwhile is applied.
#[cfg(unix)]
#[gpui::test]
fn a_silent_background_fetch_is_cancelled(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("fetch-stall");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    use_scripted_git(repo.path(), &view, &mut cx, "");
    let ssh = repo.path().join(".git/ssh");
    let started = repo.path().join(".git/ssh-started");
    write_script(&ssh, &format!(": > '{}'\nexec sleep 30", started.display()));
    run_git(
        repo.path(),
        &["config", "core.sshCommand", &format!("'{}'", ssh.display())],
    );
    run_git(
        repo.path(),
        &["remote", "add", "origin", "ssh://host.invalid/repo.git"],
    );
    outside_commit(repo.path());

    let before = Instant::now();
    view.update(&mut cx, |view, cx| {
        view.background_fetch_stall_limit = Duration::from_secs(5);
        view.background_fetch_tick(cx);
        assert!(view.background_fetch_running);
        view.watch_pending |= Kinds::HEAD | Kinds::REFS;
        view.flush_watch(cx);
        assert!(!view.watch_pending.is_empty(), "not held during the fetch");
    });
    cx.run_until_parked();

    assert!(started.exists(), "ssh was not run");
    assert!(
        before.elapsed() < Duration::from_secs(25),
        "the fetch ran until ssh ended by itself"
    );
    assert!(!view.read_with(&cx, |view, _| view.background_fetch_running));
    cx.executor().advance_clock(WATCH_FLUSH * 2);
    cx.run_until_parked();
    assert!(view.read_with(&cx, |view, _| view.watch_pending.is_empty()));
    assert_eq!(commit_count(&view, &cx), 2);
}

/// The limit is on silence, not on the length of the whole fetch.
#[cfg(unix)]
#[gpui::test]
fn a_background_fetch_that_keeps_printing_is_not_cancelled(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("fetch-printing");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let finished = repo.path().join(".git/fetch-finished");
    // 7 s of output, a line every 0.5 s, against a limit of 5 s.
    let on_fetch = format!(
        "i=0\n\
             while [ $i -lt 14 ]; do echo \"line $i\" >&2; sleep 0.5; i=$((i+1)); done\n\
             : > '{}'\n\
             exit 0",
        finished.display()
    );
    use_scripted_git(repo.path(), &view, &mut cx, &on_fetch);

    view.update(&mut cx, |view, cx| {
        view.background_fetch_stall_limit = Duration::from_secs(5);
        view.background_fetch_tick(cx);
    });
    cx.run_until_parked();

    assert!(finished.exists(), "the fetch was cut");
    assert!(!view.read_with(&cx, |view, _| view.background_fetch_running));
}

#[gpui::test]
fn a_view_resumed_during_a_failed_network_job_checks_when_it_ends(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-network-check");
    commit(repo.path(), "a.txt", "one\n");
    let missing = repo.path().with_extension("missing");
    run_git(
        repo.path(),
        &["remote", "add", "origin", missing.to_str().unwrap()],
    );
    let (mut cx, view) = open_repo_view(&repo, cx);

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.fetch_remotes(window, cx);
            assert!(view.network.is_some());
            view.park(window, cx);
        })
    });
    outside_commit(repo.path());
    cx.update(|window, cx| view.update(cx, |view, cx| view.resume(window, cx)));
    cx.run_until_parked();
    cx.executor().advance_clock(NETWORK_POLL * 2);
    cx.run_until_parked();
    assert!(view.read_with(&cx, |view, _| view.network.is_none()));
    assert_eq!(commit_count(&view, &cx), 2);
}

fn run_failing_ref_action(
    view: &mut RepositoryView,
    window: &mut Window,
    cx: &mut Context<RepositoryView>,
) {
    view.run_repo_action(window, cx, |_| {
        Err(Error::PathNotFound {
            path: "missing".into(),
        })
    });
    assert!(view.ref_action_running);
}

#[gpui::test]
fn a_view_resumed_during_a_failed_ref_action_checks_when_it_ends(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-action-check");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            run_failing_ref_action(view, window, cx);
            view.park(window, cx);
        })
    });
    outside_commit(repo.path());
    cx.update(|window, cx| view.update(cx, |view, cx| view.resume(window, cx)));
    cx.run_until_parked();
    assert_eq!(commit_count(&view, &cx), 2);
}

#[gpui::test]
fn an_activation_during_a_job_checks_when_it_ends(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("activation-job-check");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);

    outside_commit(repo.path());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            // No activation fetch: only the failing action is running.
            view.note_fetched();
            run_failing_ref_action(view, window, cx);
            view.on_window_activated(window, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(commit_count(&view, &cx), 2);
}

#[gpui::test]
fn checks_in_a_row_do_not_pile_up_fingerprint_reads(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("check-coalesce");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let before = view.read_with(&cx, |view, _| view.check_reads);

    outside_commit(repo.path());
    view.update(&mut cx, |view, cx| {
        for _ in 0..5 {
            view.check_external_changes(cx);
        }
    });
    cx.run_until_parked();
    let reads = view.read_with(&cx, |view, _| view.check_reads) - before;
    assert!(reads <= 2, "{reads} fingerprint reads");
    assert_eq!(commit_count(&view, &cx), 2);
    view.read_with(&cx, |view, _| {
        assert!(!view.check_reading && !view.check_again && !view.check_wanted);
    });
}

/// Worktree, sidebar and status reads started so far.
fn all_read_counts(
    view: &Entity<RepositoryView>,
    cx: &gpui::VisualTestContext,
) -> (usize, usize, usize) {
    let (worktrees, sidebar) = read_counts(view, cx);
    let status = view.read_with(cx, |view, cx| view.changes.read(cx).reads());
    (worktrees, sidebar, status)
}

fn reads_since(
    before: (usize, usize, usize),
    view: &Entity<RepositoryView>,
    cx: &gpui::VisualTestContext,
) -> (usize, usize, usize) {
    let after = all_read_counts(view, cx);
    (after.0 - before.0, after.1 - before.1, after.2 - before.2)
}

fn park_and_resume(
    view: &Entity<RepositoryView>,
    cx: &mut gpui::VisualTestContext,
    while_parked: impl FnOnce(),
) {
    cx.update(|window, cx| view.update(cx, |view, cx| view.park(window, cx)));
    while_parked();
    cx.update(|window, cx| view.update(cx, |view, cx| view.resume(window, cx)));
}

#[gpui::test]
fn one_resume_reads_each_view_once(cx: &mut gpui::TestAppContext) {
    for (name, commit_while_parked) in [("resume-reads-commit", true), ("resume-reads-idle", false)]
    {
        let repo = crate::test_support::TempRepo::new(name);
        commit(repo.path(), "a.txt", "one\n");
        let (mut cx, view) = open_repo_view(&repo, cx);
        let before = all_read_counts(&view, &cx);

        park_and_resume(&view, &mut cx, || {
            if commit_while_parked {
                outside_commit(repo.path());
            }
        });
        cx.run_until_parked();

        assert_eq!(reads_since(before, &view, &cx), (1, 1, 1), "{name}");
        let commits = if commit_while_parked { 2 } else { 1 };
        assert_eq!(commit_count(&view, &cx), commits, "{name}");
    }
}

#[gpui::test]
fn one_activation_after_an_outside_commit_reads_the_status_once(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("activation-reads");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let before = all_read_counts(&view, &cx);

    // A new file, so the check sees the index change as well.
    commit(repo.path(), "b.txt", "two\n");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.note_fetched();
            // Opening the window has used up the status throttle.
            view.last_quiet_changes = None;
            view.on_window_activated(window, cx);
        })
    });
    cx.run_until_parked();

    assert_eq!(reads_since(before, &view, &cx).2, 1);
    assert_eq!(commit_count(&view, &cx), 2);
}

#[gpui::test]
fn a_resume_during_a_job_reads_at_once(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-reads-job");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let before = all_read_counts(&view, &cx);

    view.update(&mut cx, |view, cx| view.set_bulk_running(true, cx));
    park_and_resume(&view, &mut cx, || {});

    assert_eq!(reads_since(before, &view, &cx), (1, 1, 1));
}

/// A second check asked for while the first one reads: the owed reads wait
/// for the second one and are still made once.
#[gpui::test]
fn a_repeated_check_keeps_the_owed_reads(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-reads-repeat");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let before = all_read_counts(&view, &cx);

    park_and_resume(&view, &mut cx, || {});
    view.update(&mut cx, |view, cx| view.check_external_changes(cx));
    assert_eq!(reads_since(before, &view, &cx), (0, 0, 0));
    cx.run_until_parked();

    assert_eq!(reads_since(before, &view, &cx), (1, 1, 1));
}

/// A check overtaken by a re-baseline is made again; the owed reads follow
/// the repeated one.
#[gpui::test]
fn a_check_overtaken_by_a_rebaseline_keeps_the_owed_reads(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("resume-reads-rebaseline");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let before = all_read_counts(&view, &cx);

    park_and_resume(&view, &mut cx, || {});
    view.update(&mut cx, |view, cx| view.rebaseline_fingerprint(cx));
    cx.run_until_parked();

    assert_eq!(reads_since(before, &view, &cx), (1, 1, 1));
}

/// A file staged in a terminal is counted by Changes after activation,
/// without visiting the Changes tab.
#[gpui::test]
fn an_external_stage_appears_on_window_activation(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("external-stage");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let changes = view.read_with(&cx, |view, _| view.changes.clone());
    assert_eq!(changes.read_with(&cx, |c, _| c.staged_count()), 0);

    std::fs::write(repo.path().join("b.txt"), "new\n").unwrap();
    run_git(repo.path(), &["add", "b.txt"]);
    cx.update(|window, cx| view.update(cx, |view, cx| view.on_window_activated(window, cx)));
    cx.run_until_parked();
    assert_eq!(
        changes.read_with(&cx, |c, _| c.staged_count()),
        1,
        "the file staged outside the app did not show up after activation"
    );
}

/// A watcher signal reloads the views after the merge delay.
#[gpui::test]
fn a_watch_signal_reloads_after_the_flush_delay(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("watch-signal");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 1);

    run_git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    let signal = WatchSignal {
        kinds: Kinds::HEAD | Kinds::REFS,
        limit_hit: false,
    };
    view.update(&mut cx, |view, cx| view.on_watch_signal(signal, cx));
    cx.run_until_parked();
    assert_eq!(
        history.read_with(&cx, |h, _| h.commit_count()),
        1,
        "the reload must wait for the merge delay"
    );
    cx.executor().advance_clock(WATCH_FLUSH * 2);
    cx.run_until_parked();
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 2);
}

/// A signal from the watcher's thread wakes the drain: no timer is involved.
#[gpui::test]
fn a_watch_signal_from_another_thread_wakes_the_view(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("watch-wake");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());
    let (tx, rx) = wake::channel();
    // The test scheduler rejects a wake from a foreign thread without this.
    cx.executor().allow_parking();
    let _drain = view.update(&mut cx, |_, cx| RepositoryView::drain_watch_signals(rx, cx));
    cx.run_until_parked();

    run_git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    std::thread::spawn(move || {
        let signal = WatchSignal {
            kinds: Kinds::HEAD | Kinds::REFS,
            limit_hit: false,
        };
        assert!(tx.send(signal).is_ok());
    })
    .join()
    .unwrap();
    cx.run_until_parked();
    assert!(
        view.read_with(&cx, |view, _| view.watch_flush.is_some()),
        "the signal did not arrive without the clock moving"
    );

    cx.executor().advance_clock(WATCH_FLUSH);
    cx.run_until_parked();
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 2);
}

#[gpui::test]
fn the_watch_drain_ends_with_its_last_sender(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("watch-drain-end");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let (tx, rx) = wake::channel();
    let other = tx.clone();
    let drain = view.update(&mut cx, |_, cx| RepositoryView::drain_watch_signals(rx, cx));
    cx.run_until_parked();

    drop(tx);
    cx.run_until_parked();
    assert!(!drain.is_ready(), "ended while a sender was left");

    drop(other);
    cx.run_until_parked();
    assert!(drain.is_ready(), "still waiting with no sender left");
}

/// An INDEX signal re-reads Changes directly: the fingerprint's index stamp
/// is not asked, so a stamp that did not change cannot veto the refresh.
#[gpui::test]
fn an_index_signal_refreshes_changes_without_the_fingerprint(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("watch-index");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let changes = view.read_with(&cx, |view, _| view.changes.clone());

    std::fs::write(repo.path().join("a.txt"), "two\n").unwrap();
    run_git(repo.path(), &["add", "a.txt"]);
    view.update(&mut cx, |view, cx| {
        // Pretend the baseline already holds the new index stamp: the fingerprint
        // comparison alone would see no change.
        view.fingerprint = read_fingerprint(view.git.clone().unwrap(), &view.root);
        let signal = WatchSignal {
            kinds: Kinds::INDEX,
            limit_hit: false,
        };
        view.on_watch_signal(signal, cx);
    });
    cx.executor().advance_clock(WATCH_FLUSH * 2);
    cx.run_until_parked();
    assert_eq!(changes.read_with(&cx, |c, _| c.staged_count()), 1);
}

/// Signals are held while the app runs a ref action and applied after it.
#[gpui::test]
fn watch_signals_are_held_while_a_ref_action_runs(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("watch-held");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let history = view.read_with(&cx, |view, _| view.history());

    run_git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "two"]);
    view.update(&mut cx, |view, cx| {
        view.ref_action_running = true;
        let signal = WatchSignal {
            kinds: Kinds::REFS,
            limit_hit: false,
        };
        view.on_watch_signal(signal, cx);
    });
    cx.executor().advance_clock(WATCH_FLUSH * 2);
    cx.run_until_parked();
    assert_eq!(
        history.read_with(&cx, |h, _| h.commit_count()),
        1,
        "applied while a ref action was running"
    );
    assert!(!view.read_with(&cx, |view, _| view.watch_pending.is_empty()));

    view.update(&mut cx, |view, cx| {
        view.ref_action_running = false;
        view.retry_watch_flush(cx);
    });
    cx.executor().advance_clock(WATCH_FLUSH * 2);
    cx.run_until_parked();
    assert_eq!(history.read_with(&cx, |h, _| h.commit_count()), 2);
    assert!(view.read_with(&cx, |view, _| view.watch_pending.is_empty()));
}

/// Worktree and sidebar reads started so far.
fn read_counts(view: &Entity<RepositoryView>, cx: &gpui::VisualTestContext) -> (usize, usize) {
    view.read_with(cx, |view, cx| {
        (view.worktrees_model.read(cx).reads(), view.sidebar_reads)
    })
}

#[gpui::test]
fn outside_change_reloads_do_not_pile_up(cx: &mut gpui::TestAppContext) {
    for (name, kinds) in [
        ("coalesce-kinds", Kinds::WORKTREES | Kinds::CONFIG),
        ("coalesce-rescan", Kinds::RESCAN),
    ] {
        let repo = crate::test_support::TempRepo::new(name);
        commit(repo.path(), "a.txt", "one\n");
        let (mut cx, view) = open_repo_view(&repo, cx);
        let linked = repo.path().with_extension("linked");
        let linked_arg = linked.to_str().unwrap();
        run_git(
            repo.path(),
            &["worktree", "add", "-q", "-b", "side", linked_arg],
        );
        let before = read_counts(&view, &cx);
        let status_reads = |view: &RepositoryView, cx: &App| view.changes.read(cx).reads();
        let status_before = view.read_with(&cx, status_reads);

        view.update(&mut cx, |view, cx| {
            for _ in 0..5 {
                let signal = WatchSignal {
                    kinds,
                    limit_hit: false,
                };
                view.on_watch_signal(signal, cx);
                view.flush_watch(cx);
            }
        });
        cx.run_until_parked();

        let after = read_counts(&view, &cx);
        let (worktrees, sidebar) = (after.0 - before.0, after.1 - before.1);
        let status = view.read_with(&cx, status_reads) - status_before;
        assert!(worktrees <= 2, "{name}: {worktrees} worktree reads");
        assert!(sidebar <= 2, "{name}: {sidebar} sidebar reads");
        assert!(status <= 2, "{name}: {status} status reads");
        view.read_with(&cx, |view, cx| {
            assert_eq!(view.worktrees_model.read(cx).entries().len(), 2);
            let extras = view.sidebar_extras.as_ref().unwrap();
            assert_eq!(extras.worktrees.len(), 2);
        });
        let _ = std::fs::remove_dir_all(&linked);
    }
}

#[gpui::test]
fn a_sidebar_reload_supersedes_a_running_quiet_load(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("sidebar-supersede");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);

    for new_root in [false, true] {
        let before = read_counts(&view, &cx).1;
        view.update(&mut cx, |view, cx| {
            view.refresh_quiet_with(PrTrigger::Focus, cx);
            view.refresh_quiet_with(PrTrigger::Focus, cx);
            let superseded = view.sidebar_generation;
            if new_root {
                view.sidebar_root = None;
                view.ensure_sidebar(cx);
            } else {
                view.refresh(cx);
            }
            assert_eq!(view.sidebar_reads - before, 2);
            assert_eq!(view.sidebar_again, None);
            // The late answer neither shows nor unmarks the newer load.
            view.set_sidebar_extras(superseded, SidebarExtras::default(), cx);
            assert!(view.sidebar_loading);
            assert!(!view.sidebar_extras.as_ref().unwrap().worktrees.is_empty());
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert!(!view.sidebar_loading);
            assert_eq!(view.sidebar_reads - before, 2);
        });
    }
}

#[gpui::test]
fn a_coalesced_sidebar_load_keeps_its_own_trigger(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("sidebar-trigger");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, view) = open_repo_view(&repo, cx);
    let before = read_counts(&view, &cx).1;

    view.update(&mut cx, |view, cx| {
        view.refresh_with(PrTrigger::Manual, cx);
        view.refresh_quiet_with(PrTrigger::AfterNetwork, cx);
        assert_eq!(view.hosting_trigger, PrTrigger::Manual);
        assert_eq!(view.sidebar_again, Some(PrTrigger::AfterNetwork));

        // The running load answers: it consumes its own trigger, then the
        // rerun starts with the one it was asked with.
        let extras = view.sidebar_extras.clone().unwrap();
        view.set_sidebar_extras(view.sidebar_generation, extras, cx);
        assert_eq!(view.hosting_trigger, PrTrigger::AfterNetwork);
        assert_eq!(view.sidebar_reads - before, 2);
        assert!(view.sidebar_loading);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.hosting_trigger, PrTrigger::Focus);
        assert_eq!(view.sidebar_again, None);
    });
}

/// Only an open repository is watched and fetched: once its window shows the welcome
/// screen, the view (with its watcher, fetch loop and tasks) is dropped.
#[gpui::test]
fn a_repository_view_is_released_when_the_workspace_shows_welcome(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("release-welcome");
    commit(repo.path(), "a.txt", "one\n");
    let (mut cx, workspace) = crate::test_support::open_workspace(crate::test_support::git(), cx);
    let path = repo.path().to_path_buf();
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_repository(path, window, cx)
        });
    });
    cx.run_until_parked();
    let weak = cx.update(|_, cx| {
        workspace
            .read(cx)
            .repository_for_test()
            .expect("the repository is open")
            .downgrade()
    });
    assert!(weak.upgrade().is_some());

    cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.show_welcome(window, cx)));
    cx.run_until_parked();
    assert!(
        weak.upgrade().is_none(),
        "the repository view outlived the switch to Welcome"
    );
}

/// Opening another repository in the same window drops the previous view too.
#[gpui::test]
fn a_repository_view_is_released_when_another_repository_opens(cx: &mut gpui::TestAppContext) {
    let first = crate::test_support::TempRepo::new("release-first");
    commit(first.path(), "a.txt", "one\n");
    let second = crate::test_support::TempRepo::new("release-second");
    commit(second.path(), "b.txt", "two\n");
    let (mut cx, workspace) = crate::test_support::open_workspace(crate::test_support::git(), cx);
    let mut weak = None;
    for path in [first.path(), second.path()] {
        let path = path.to_path_buf();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_repository(path, window, cx)
            });
        });
        cx.run_until_parked();
        if weak.is_none() {
            weak = cx.update(|_, cx| {
                workspace
                    .read(cx)
                    .repository_for_test()
                    .map(|view| view.downgrade())
            });
        }
    }
    let weak = weak.expect("the first view");
    assert!(
        weak.upgrade().is_none(),
        "the first repository view outlived opening another repository"
    );
}
