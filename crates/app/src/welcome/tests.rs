use super::*;

#[test]
fn the_filter_is_case_insensitive_on_the_name_or_the_path() {
    let matches = |name, path, filter: &str| matches_filter(name, path, &filter.to_lowercase());
    assert!(matches("GitWarp", "~/dev/gitwarp", ""));
    assert!(matches("GitWarp", "~/dev/gitwarp", "git"));
    assert!(matches("GitWarp", "~/dev/gitwarp", "GITWARP"));
    assert!(matches("notes", "/mnt/data/notes", "mnt/Data"));
    assert!(!matches("notes", "/mnt/data/notes", "gitwarp"));
}

#[test]
fn the_row_name_is_the_last_component() {
    assert_eq!(recent_name(Path::new("/home/user/gitwarp")), "gitwarp");
    assert_eq!(recent_name(Path::new("/")), "/");
}

/// Opening an existing repository from the Initialize dialog runs from
/// the dialog's own update; the flow re-enters it only after that
/// returned, so no double entity lease.
#[gpui::test]
fn opening_an_existing_repository_closes_the_initialize_dialog(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("init-dialog");
    let git = crate::test_support::git();
    let (mut cx, workspace) = crate::test_support::open_workspace(git.clone(), cx);

    let view = cx.update(|window, cx| {
        cx.new(|cx| WelcomeView::new(Ok(git), workspace.downgrade(), window, cx))
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.open_init_dialog(window, cx));
    });
    let dialog = view
        .read_with(&cx, |view, _| view.dialog.clone())
        .expect("the Initialize dialog is open");

    dialog.update(&mut cx, |dialog, cx| {
        dialog.ignore_change = true;
        dialog.folder.update(cx, |input, cx| {
            input.set_text(repo.path().display().to_string(), cx)
        });
        dialog.flow.update(cx, |flow, cx| {
            flow.probe(repo.path().to_path_buf(), false, cx)
        });
    });
    cx.run_until_parked();
    assert_eq!(
        dialog.update(&mut cx, |dialog, cx| dialog.spec(cx).kind),
        StatusKind::Repo,
        "the folder was not classified as a repository"
    );

    cx.update(|window, cx| {
        dialog.update(cx, |dialog, cx| dialog.activate(window, cx));
    });
    cx.run_until_parked();

    assert_eq!(
        cx.update(|window, cx| overlay::layer_count(window, cx)),
        0,
        "the dialog stayed open"
    );
    assert!(
        view.read_with(&cx, |view, _| view.dialog.is_none()),
        "the welcome view kept the closed dialog"
    );
    assert!(
        cx.debug_bounds("sidebar-filter").is_some(),
        "the workspace did not open the repository"
    );
}

/// Opens the real welcome window and drives the Initialize dialog through
/// its action, so the builder, the focus trap and Esc are exercised.
#[gpui::test]
fn ctrl_n_opens_and_escape_closes_the_initialize_dialog(cx: &mut gpui::TestAppContext) {
    use gpui::{
        point, size, AppContext, Bounds, VisualTestContext, WindowBackgroundAppearance,
        WindowBounds, WindowDecorations, WindowOptions,
    };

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
                cx.new(|cx| {
                    Workspace::new(
                        None,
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
    cx.update(|window, _| window.activate_window());
    assert!(
        cx.debug_bounds("recent-filter").is_some(),
        "the welcome screen did not render"
    );

    cx.update(|window, cx| window.dispatch_action(Box::new(NewRepository), cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|window, cx| overlay::layer_count(window, cx)),
        1,
        "Ctrl N did not open the Initialize dialog"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(
        cx.update(|window, cx| overlay::layer_count(window, cx)),
        0,
        "Escape did not close the dialog"
    );

    cx.update(|window, cx| window.dispatch_action(Box::new(crate::workspace::OpenCloneDialog), cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|window, cx| overlay::layer_count(window, cx)),
        1,
        "Ctrl Shift O did not open the Clone dialog"
    );
}

/// A missing folder shows its chip and a real repository does not; Enter
/// on the unavailable row leaves the welcome screen open.
#[gpui::test]
fn an_unavailable_recent_row_shows_a_chip_and_does_not_open(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-states");
    let gone = repo.path().join("gone");
    let settings = crate::settings::Settings {
        recent: vec![
            RecentRepo {
                path: gone.clone(),
                last_opened: 2,
            },
            RecentRepo {
                path: repo.path().to_path_buf(),
                last_opened: 1,
            },
        ],
        ..Default::default()
    };
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(None, settings));
    });
    let (mut cx, workspace) = crate::test_support::open_workspace(crate::test_support::git(), cx);
    // The first render starts the checks; give them time to finish.
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-chip-0").is_some(),
        "the missing folder has no chip"
    );
    assert!(
        cx.debug_bounds("recent-chip-1").is_none(),
        "the real repository has a chip"
    );

    // Row 0 (the missing folder) is selected: Enter must not open it.
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::Confirm), cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-filter").is_some(),
        "an unavailable row left the welcome screen"
    );
    assert!(workspace.read_with(&cx, |workspace, _| workspace
        .repository_for_test()
        .is_none()));

    // The real repository still opens with Enter.
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::SelectNext), cx));
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::Confirm), cx));
    cx.run_until_parked();
    assert!(workspace.read_with(&cx, |workspace, _| workspace
        .repository_for_test()
        .is_some()));
}
/// Four recent entries (none exists on disk; removal does not care) in the real window.
fn open_with_recent(cx: &mut gpui::TestAppContext) -> (gpui::VisualTestContext, Vec<PathBuf>) {
    let paths: Vec<PathBuf> = ["a", "b", "c", "d"]
        .iter()
        .map(|name| PathBuf::from(format!("/nonexistent-recent/{name}")))
        .collect();
    let cx = open_with_paths(cx, &paths);
    (cx, paths)
}

/// The real welcome window with `paths` as the recent list, most recent first.
fn open_with_paths(cx: &mut gpui::TestAppContext, paths: &[PathBuf]) -> gpui::VisualTestContext {
    open_with_paths_in_workspace(cx, paths).0
}

fn open_with_paths_in_workspace(
    cx: &mut gpui::TestAppContext,
    paths: &[PathBuf],
) -> (gpui::VisualTestContext, gpui::Entity<Workspace>) {
    let settings = crate::settings::Settings {
        recent: paths
            .iter()
            .enumerate()
            .map(|(i, path)| RecentRepo {
                path: path.clone(),
                last_opened: 100 - i as u64,
            })
            .collect(),
        ..Default::default()
    };
    cx.update(|cx| {
        cx.set_global(crate::AppSettings::new(None, settings));
    });
    crate::test_support::open_workspace(crate::test_support::git(), cx)
}

fn click_selector(cx: &mut gpui::VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

fn recent_paths(cx: &mut gpui::VisualTestContext) -> Vec<PathBuf> {
    cx.update(|_, cx| read_recent(cx).into_iter().map(|r| r.path).collect())
}

fn click_row(cx: &mut gpui::VisualTestContext, index: usize, modifiers: gpui::Modifiers) {
    // `debug_bounds` wants a `'static` selector; a leaked string is fine in a test.
    let selector: &'static str = Box::leak(format!("recent-row-{index}").into_boxed_str());
    let bounds = cx.debug_bounds(selector).expect("the row is rendered");
    cx.simulate_click(bounds.center(), modifiers);
    cx.run_until_parked();
}

fn ctrl(cx: &mut gpui::VisualTestContext) -> gpui::Modifiers {
    cx.update(|_, cx| gpui::Modifiers::secondary_key(cx))
}

/// Ctrl-click two rows, Del removes both and shows a toast with Undo;
/// the Undo puts them back where they were.
#[gpui::test]
fn ctrl_click_two_rows_then_del_removes_both_and_undo_restores_them(cx: &mut gpui::TestAppContext) {
    let (mut cx, paths) = open_with_recent(cx);
    cx.run_until_parked();
    // The cursor starts on row 0; Ctrl+click adds row 2.
    let modifiers = ctrl(&mut cx);
    click_row(&mut cx, 2, modifiers);
    assert!(
        cx.debug_bounds("recent-footer-selected").is_some(),
        "two selected rows did not bring up the selection footer"
    );

    cx.update(|window, cx| window.dispatch_action(Box::new(RemoveSelected), cx));
    cx.run_until_parked();
    assert_eq!(
        recent_paths(&mut cx),
        vec![paths[1].clone(), paths[3].clone()]
    );
    assert!(
        cx.debug_bounds("recent-footer-selected").is_none(),
        "the selection footer outlived the removed rows"
    );
    let action = cx.update(|window, cx| {
        let toasts = toast::toasts(window, cx);
        assert_eq!(toasts.len(), 1, "no Undo toast after a removal");
        assert_eq!(toasts[0].message, "Removed 2 repositories from Recent");
        toasts[0]
            .body
            .as_ref()
            .and_then(|body| body.action.clone())
            .expect("the toast has an Undo button")
    });

    cx.update(|window, cx| (action.on_click)(window, cx));
    cx.run_until_parked();
    assert_eq!(
        recent_paths(&mut cx),
        paths,
        "Undo did not restore the order"
    );
}

/// Ctrl+A selects every visible row, Shift+click selects a range and Esc
/// drops a multi-selection.
#[gpui::test]
fn select_all_shift_click_and_escape(cx: &mut gpui::TestAppContext) {
    let (mut cx, paths) = open_with_recent(cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("recent-footer-selected").is_none());

    cx.update(|window, cx| window.dispatch_action(Box::new(SelectAllRecent), cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-footer-selected").is_some(),
        "Ctrl+A did not select the rows"
    );

    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::Cancel), cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-footer-selected").is_none(),
        "Esc did not clear the selection"
    );

    // Shift+click from row 0 to row 1, then remove the pair with the footer link.
    click_row(&mut cx, 1, gpui::Modifiers::shift());
    assert!(cx.debug_bounds("recent-footer-selected").is_some());
    let link = cx
        .debug_bounds("recent-footer-remove")
        .expect("the footer has a Remove link");
    cx.simulate_click(link.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(recent_paths(&mut cx), paths[2..].to_vec());
}

/// One real repository and two missing folders, in that order.
fn open_mixed(
    cx: &mut gpui::TestAppContext,
    repo: &crate::test_support::TempRepo,
) -> (gpui::VisualTestContext, Vec<PathBuf>) {
    let paths = vec![
        repo.path().to_path_buf(),
        repo.path().join("gone-1"),
        repo.path().join("gone-2"),
    ];
    let cx = open_with_paths(cx, &paths);
    (cx, paths)
}

/// The cleanup bar exists only while something is unavailable; "Show only
/// these" narrows the list and "Remove 2" clears the dead entries in one click.
#[gpui::test]
fn the_cleanup_bar_filters_and_removes_every_unavailable_row(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-cleanup");
    let (mut cx, paths) = open_mixed(cx, &repo);
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-cleanup").is_some(),
        "no cleanup bar with two unavailable rows"
    );
    assert!(cx.debug_bounds("recent-row-2").is_some());

    click_selector(&mut cx, "recent-cleanup-only");
    assert!(cx.debug_bounds("recent-row-1").is_some());
    assert!(
        cx.debug_bounds("recent-row-2").is_none(),
        "Show only these kept the available row"
    );
    click_selector(&mut cx, "recent-cleanup-only");
    assert!(
        cx.debug_bounds("recent-row-2").is_some(),
        "Show all did not bring the rows back"
    );

    click_selector(&mut cx, "recent-cleanup-remove");
    assert_eq!(recent_paths(&mut cx), vec![paths[0].clone()]);
    assert!(
        cx.debug_bounds("recent-cleanup").is_none(),
        "the cleanup bar outlived the unavailable rows"
    );
    // One Undo restores them all.
    let action = cx.update(|window, cx| {
        toast::toasts(window, cx)[0]
            .body
            .as_ref()
            .and_then(|body| body.action.clone())
            .expect("the toast has an Undo button")
    });
    cx.update(|window, cx| (action.on_click)(window, cx));
    cx.run_until_parked();
    assert_eq!(recent_paths(&mut cx), paths);
}

#[gpui::test]
fn there_is_no_cleanup_bar_when_every_row_is_available(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-all-good");
    let paths = vec![repo.path().to_path_buf()];
    let mut cx = open_with_paths(cx, &paths);
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(cx.debug_bounds("recent-row-0").is_some());
    assert!(cx.debug_bounds("recent-cleanup").is_none());
}

/// A selected unavailable row swaps its time for Remove and Locate…; an
/// available one does not. Remove acts on the row alone.
#[gpui::test]
fn a_selected_unavailable_row_shows_inline_actions(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-inline");
    let (mut cx, paths) = open_mixed(cx, &repo);
    cx.run_until_parked();
    cx.run_until_parked();
    // Row 0 (the cursor) is the available repository.
    assert!(cx.debug_bounds("recent-inline-remove-0").is_none());
    click_row(&mut cx, 1, gpui::Modifiers::default());
    assert!(cx.debug_bounds("recent-inline-locate-1").is_some());
    assert!(
        cx.debug_bounds("recent-inline-remove-0").is_none(),
        "an unselected row shows inline actions"
    );
    // Two selected rows: no inline actions, the footer takes over.
    let modifiers = ctrl(&mut cx);
    click_row(&mut cx, 2, modifiers);
    assert!(cx.debug_bounds("recent-inline-locate-1").is_none());

    click_row(&mut cx, 2, gpui::Modifiers::default());
    click_selector(&mut cx, "recent-inline-remove-2");
    assert_eq!(recent_paths(&mut cx), paths[..2].to_vec());
}

/// Right click selects a row that is not part of the selection and opens
/// a menu; on a row inside a multi-selection the selection stays.
#[gpui::test]
fn right_click_opens_the_row_menu_and_selects_the_row(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-menu");
    let (mut cx, _paths) = open_mixed(cx, &repo);
    cx.run_until_parked();
    cx.run_until_parked();
    let center = |cx: &mut gpui::VisualTestContext, index: usize| {
        let selector: &'static str = Box::leak(format!("recent-row-{index}").into_boxed_str());
        cx.debug_bounds(selector).expect(selector).center()
    };

    let at = center(&mut cx, 2);
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 1);
    assert!(
        cx.debug_bounds("recent-inline-locate-2").is_some(),
        "the right-clicked row was not selected"
    );
    // The scrim swallows the next press and closes the menu.
    let at = center(&mut cx, 0);
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 0);

    cx.update(|window, cx| window.dispatch_action(Box::new(SelectAllRecent), cx));
    cx.run_until_parked();
    let at = center(&mut cx, 1);
    cx.simulate_mouse_down(at, gpui::MouseButton::Right, gpui::Modifiers::default());
    assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 1);
    assert!(
        cx.debug_bounds("recent-footer-selected").is_some(),
        "right click inside the selection dropped it"
    );
}

fn labels(entries: &[MenuEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item(item) => item.label.to_string(),
            MenuEntry::Separator => "—".to_string(),
            MenuEntry::Header(header) => header.label.to_string(),
            MenuEntry::Filter { .. } => "<filter>".to_string(),
        })
        .collect()
}

fn noop_run(_: MenuCommand) -> MenuRun {
    Rc::new(|_, _| {})
}

#[gpui::test]
fn the_row_menu_matches_the_row(cx: &mut gpui::TestAppContext) {
    cx.update(ui::init).expect("ui::init");
    assert_eq!(
        labels(&row_menu_entries(RowMenu::Available, noop_run)),
        [
            "Open",
            "Open in new window",
            "Reveal in file manager",
            "Copy path",
            "—",
            "Remove from list"
        ]
    );
    assert_eq!(
        labels(&row_menu_entries(RowMenu::Unavailable, noop_run)),
        ["Locate…", "Copy path", "—", "Remove from list"]
    );
    assert_eq!(
        labels(&row_menu_entries(RowMenu::Many(3), noop_run)),
        ["Remove 3 from list"]
    );
    let entries = row_menu_entries(RowMenu::Available, noop_run);
    let MenuEntry::Item(remove) = entries.last().unwrap() else {
        panic!("the last entry is the Remove item");
    };
    assert!(remove.danger);
    assert_eq!(remove.shortcut.as_deref(), Some("Del"));
}

#[test]
fn locate_requires_the_picked_folder_to_be_the_root_and_not_a_worktree() {
    let picked = Path::new("/work/proj/sub");
    let never = |_: &Path| false;
    assert_eq!(
        locate_outcome(picked, Ok(picked.to_path_buf()), never),
        LocateOutcome::Repository(picked.to_path_buf())
    );
    // `Repo::open` found an enclosing repository (a parent dotfiles repo).
    assert_eq!(
        locate_outcome(picked, Ok(PathBuf::from("/work")), never),
        LocateOutcome::NotRepository
    );
    assert_eq!(
        locate_outcome(
            picked,
            Err(Error::NotARepository {
                path: picked.to_path_buf()
            }),
            never
        ),
        LocateOutcome::NotRepository
    );
    assert_eq!(
        locate_outcome(picked, Ok(picked.to_path_buf()), |_| true),
        LocateOutcome::LinkedWorktree
    );
    assert!(matches!(
        locate_outcome(
            picked,
            Err(Error::PathNotFound {
                path: picked.to_path_buf()
            }),
            never
        ),
        LocateOutcome::Failed(_)
    ));
}

#[test]
fn relocate_target_follows_the_picked_repository_root() {
    let recent = |paths: &[&str]| -> Vec<RecentRepo> {
        paths
            .iter()
            .map(|path| RecentRepo {
                path: PathBuf::from(path),
                last_opened: 1,
            })
            .collect()
    };
    let list = recent(&["/old/app", "/other/app"]);
    let old = Path::new("/old/app");
    assert_eq!(
        relocate_target(old, Path::new("/old/app"), &list),
        Relocation::Unchanged
    );
    assert_eq!(
        relocate_target(old, Path::new("/moved/app"), &list),
        Relocation::Moved(PathBuf::from("/moved/app"))
    );
    // The list already has the target: the entry merges into it.
    assert_eq!(
        relocate_target(old, Path::new("/other/app"), &list),
        Relocation::Merged(PathBuf::from("/other/app"))
    );
}

/// The × button of a row removes just that row.
#[gpui::test]
fn the_remove_button_removes_its_row_only(cx: &mut gpui::TestAppContext) {
    let (mut cx, paths) = open_with_recent(cx);
    cx.run_until_parked();
    let button = cx
        .debug_bounds("recent-remove-1")
        .expect("the row has a remove button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let mut expected = paths.clone();
    expected.remove(1);
    assert_eq!(recent_paths(&mut cx), expected);
}

/// A row cached as unavailable opens with Enter once the folder is back: the
/// key re-checks it instead of staying dead for the session.
#[gpui::test]
fn enter_on_an_unavailable_row_rechecks_and_opens_it_when_it_came_back(
    cx: &mut gpui::TestAppContext,
) {
    let repo = crate::test_support::TempRepo::new("recent-recheck");
    let path = repo.path().to_path_buf();
    let away = path.with_extension("away");
    std::fs::rename(&path, &away).unwrap();
    let (mut cx, workspace) = open_with_paths_in_workspace(cx, std::slice::from_ref(&path));
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-chip-0").is_some(),
        "not unavailable"
    );

    // Still gone: Enter keeps the row selected and the screen open, and
    // says why nothing happened.
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::Confirm), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("recent-chip-0").is_some());
    let messages: Vec<String> = cx.update(|window, cx| {
        toast::toasts(window, cx)
            .iter()
            .map(|t| t.message.to_string())
            .collect()
    });
    assert_eq!(
        messages,
        vec![format!(
            "Still unavailable: {}",
            ui::t!("welcome.recent.state.missing")
        )]
    );
    assert!(workspace.read_with(&cx, |w, _| w.repository_for_test().is_none()));

    // The folder comes back (a remounted share).
    std::fs::rename(&away, &path).unwrap();
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::Confirm), cx));
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(workspace.read_with(&cx, |w, _| w.repository_for_test().is_some()));
}

/// Activating the window again re-checks every row without a click.
#[gpui::test]
fn window_activation_rechecks_the_rows(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-activate");
    let path = repo.path().to_path_buf();
    let away = path.with_extension("away");
    std::fs::rename(&path, &away).unwrap();
    let (mut cx, _workspace) = open_with_paths_in_workspace(cx, std::slice::from_ref(&path));
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(cx.debug_bounds("recent-chip-0").is_some());

    // Another window takes the activation, so re-activating this one is a change.
    struct Blank;
    impl Render for Blank {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    let other = cx.update(|_, cx| {
        cx.open_window(gpui::WindowOptions::default(), |_, cx| cx.new(|_| Blank))
            .expect("open the second window")
    });
    other
        .update(&mut cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();

    std::fs::rename(&away, &path).unwrap();
    // Activations within the throttle interval do not re-check.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-chip-0").is_some(),
        "a re-check ran within the throttle interval"
    );
    other
        .update(&mut cx, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(REPROBE_INTERVAL);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-chip-0").is_none(),
        "the row stayed unavailable after the window was activated"
    );
}

/// A linked worktree recorded by an older version is removed from the
/// stored list once the background check has seen it.
#[gpui::test]
fn linked_worktree_entries_are_not_listed(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-worktree");
    let wt = repo.path().join("wt");
    let gitdir = repo.path().join(".git/worktrees/wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&gitdir).unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", gitdir.display())).unwrap();
    let paths = vec![wt, repo.path().to_path_buf()];
    let mut cx = open_with_paths(cx, &paths);
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(cx.debug_bounds("recent-row-0").is_some());
    assert!(
        cx.debug_bounds("recent-row-1").is_none(),
        "the linked worktree is still listed"
    );
    assert_eq!(recent_paths(&mut cx), vec![paths[1].clone()]);
}

/// Undo still restores the entries after the welcome view is gone (a
/// repository opened within the toast's lifetime).
#[gpui::test]
fn undo_works_after_the_welcome_view_is_gone(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("recent-undo-gone");
    let (mut cx, paths) = open_mixed(cx, &repo);
    cx.run_until_parked();
    cx.run_until_parked();
    click_selector(&mut cx, "recent-cleanup-remove");
    assert_eq!(recent_paths(&mut cx), vec![paths[0].clone()]);
    let action = cx.update(|window, cx| {
        toast::toasts(window, cx)[0]
            .body
            .as_ref()
            .and_then(|body| body.action.clone())
            .expect("the toast has an Undo button")
    });

    // Opening the repository replaces the welcome screen.
    click_row(&mut cx, 0, gpui::Modifiers::default());
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::actions::Confirm), cx));
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-filter").is_none(),
        "the welcome screen is still up"
    );

    cx.update(|window, cx| (action.on_click)(window, cx));
    cx.run_until_parked();
    let restored = recent_paths(&mut cx);
    assert!(
        paths[1..].iter().all(|path| restored.contains(path)),
        "Undo did nothing: {restored:?}"
    );
}

/// Shift+↓ extends the list's selection only while the list is focused; in
/// the filter field it must leave the selection alone.
#[gpui::test]
fn shift_arrows_in_the_filter_field_do_not_change_the_selection(cx: &mut gpui::TestAppContext) {
    let (mut cx, _paths) = open_with_recent(cx);
    cx.run_until_parked();
    let filter = cx.debug_bounds("recent-filter").expect("filter");
    cx.simulate_click(filter.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.dispatch_action(Box::new(ExtendNext), cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-footer-selected").is_none(),
        "Shift+Down in the filter extended the list selection"
    );

    click_row(&mut cx, 0, gpui::Modifiers::default());
    cx.update(|window, cx| window.dispatch_action(Box::new(ExtendNext), cx));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("recent-footer-selected").is_some(),
        "Shift+Down in the list did not extend the selection"
    );
}

/// Shift+F10 / the Menu key open the cursor row's menu with its first item
/// highlighted, so Enter runs it (Open) at once.
#[gpui::test]
fn the_menu_key_opens_the_cursor_rows_menu_and_enter_runs_its_first_item(
    cx: &mut gpui::TestAppContext,
) {
    let repo = crate::test_support::TempRepo::new("recent-menu-key");
    let (mut cx, workspace) =
        open_with_paths_in_workspace(cx, std::slice::from_ref(&repo.path().to_path_buf()));
    cx.run_until_parked();
    cx.run_until_parked();
    cx.update(|window, cx| window.dispatch_action(Box::new(OpenRowMenu), cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 1);
    assert!(workspace.read_with(&cx, |w, _| w.repository_for_test().is_none()));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.run_until_parked();
    assert!(
        workspace.read_with(&cx, |w, _| w.repository_for_test().is_some()),
        "Enter did not run the menu's first item"
    );
}

/// Ctrl+Z restores the last removal while its toast is visible, and only once.
#[gpui::test]
fn undo_removal_restores_the_entries_once(cx: &mut gpui::TestAppContext) {
    let (mut cx, paths) = open_with_recent(cx);
    cx.run_until_parked();
    cx.update(|window, cx| window.dispatch_action(Box::new(RemoveSelected), cx));
    cx.run_until_parked();
    assert_eq!(recent_paths(&mut cx), paths[1..].to_vec());

    cx.update(|window, cx| window.dispatch_action(Box::new(UndoRemoval), cx));
    cx.run_until_parked();
    assert_eq!(recent_paths(&mut cx), paths);
    assert_eq!(
        cx.update(|window, cx| toast::count(window, cx)),
        0,
        "the Undo toast stayed after Ctrl+Z"
    );
    // Nothing left to undo: a second press changes nothing.
    cx.update(|window, cx| window.dispatch_action(Box::new(RemoveSelected), cx));
    cx.run_until_parked();
    cx.executor().advance_clock(UNDO_LIFETIME);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.update(|window, cx| toast::count(window, cx)), 0);
    cx.update(|window, cx| window.dispatch_action(Box::new(UndoRemoval), cx));
    cx.run_until_parked();
    assert_eq!(
        recent_paths(&mut cx),
        paths[1..].to_vec(),
        "Ctrl+Z restored after the toast had expired"
    );
}

/// At most `MAX_PROBES` checks run at once; the rest wait and still finish.
#[gpui::test]
fn only_a_few_checks_run_at_once(cx: &mut gpui::TestAppContext) {
    let paths: Vec<PathBuf> = (0..10)
        .map(|n| PathBuf::from(format!("/nonexistent-recent/{n}")))
        .collect();
    let (mut cx, workspace) = open_with_paths_in_workspace(cx, &paths);
    let view = workspace.read_with(&cx, |w, _| w.welcome_for_test().expect("welcome"));
    // Window activation re-checks every row: the slots fill, the rest queue.
    view.update_in(&mut cx, |view, window, cx| {
        view.states.clear();
        view.probing.clear();
        view.probe_queue.clear();
        view.last_reprobe = None;
        view.reprobe_all(window, cx);
        assert_eq!(view.probing.len(), MAX_PROBES);
        assert_eq!(view.probe_queue.len(), paths.len() - MAX_PROBES);
    });
    cx.run_until_parked();
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(view.probing.is_empty() && view.probe_queue.is_empty());
        assert_eq!(view.states.len(), paths.len(), "a queued check never ran");
    });
}
