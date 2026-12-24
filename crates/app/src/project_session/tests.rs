use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::repo_view::ParkState;
use crate::test_support::{self, TempRepo};

/// Commits `file` in `repo`.
fn commit(repo: &Path, file: &str, message: &str) {
    std::fs::write(repo.join(file), message).expect("write the committed file");
    for args in [&["add", "-A"][..], &["commit", "-q", "-m", message]] {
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
}

/// A repository with two commits.
fn repo(name: &str) -> TempRepo {
    let repo = TempRepo::new(name);
    commit(repo.path(), "a.txt", "one");
    commit(repo.path(), "b.txt", "two");
    repo
}

struct Window {
    cx: VisualTestContext,
    workspace: Entity<Workspace>,
    session: Entity<ProjectSession>,
    id: String,
}

/// Opens a project over `repos` and waits for the first one.
fn open(repos: &[&TempRepo], cx: &mut TestAppContext) -> Window {
    let paths: Vec<PathBuf> = repos.iter().map(|repo| repo.path().to_path_buf()).collect();
    open_paths(&paths, cx)
}

fn open_paths(paths: &[PathBuf], cx: &mut TestAppContext) -> Window {
    open_in(None, paths, cx)
}

/// Opens a project that was scanned from `folder`.
fn open_in(folder: Option<PathBuf>, paths: &[PathBuf], cx: &mut TestAppContext) -> Window {
    let id = test_support::seed_project_in(cx, "web", folder, paths);
    let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
    let session = test_support::open_project(&workspace, &id, &mut cx);
    Window {
        cx,
        workspace,
        session,
        id,
    }
}

impl Window {
    fn switch(&mut self, path: &Path) {
        let weak = self.session.downgrade();
        let path = path.to_path_buf();
        self.cx
            .update(|window, cx| ProjectSession::request_switch(&weak, path, window, cx));
        self.cx.run_until_parked();
        self.cx.run_until_parked();
    }

    fn active(&mut self) -> Option<Entity<RepositoryView>> {
        self.session.read_with(&self.cx, |s, _| s.active_view())
    }

    fn active_path(&mut self) -> Option<PathBuf> {
        let view = self.active()?;
        Some(view.read_with(&self.cx, |view, _| view.path().to_path_buf()))
    }

    fn view(&mut self, path: &Path) -> Option<Entity<RepositoryView>> {
        self.session
            .read_with(&self.cx, |s, _| s.view_for_test(path))
    }

    fn park_state(&mut self, path: &Path) -> ParkState {
        let view = self.view(path).expect("the view is built");
        view.read_with(&self.cx, |view, _| view.park_state_for_test())
    }

    fn live(&mut self) -> Vec<PathBuf> {
        self.session
            .read_with(&self.cx, |s, _| s.live_paths_for_test())
    }

    fn recent(&mut self) -> usize {
        self.cx
            .update(|_, cx| cx.global::<crate::AppSettings>().settings.recent.len())
    }

    fn last_project(&mut self) -> Option<String> {
        self.cx.update(|_, cx| {
            cx.global::<crate::AppSettings>()
                .settings
                .last_project
                .clone()
        })
    }
}

#[gpui::test]
fn opening_a_project_shows_its_first_repository(cx: &mut TestAppContext) {
    let (a, b) = (repo("proj-a"), repo("proj-b"));
    let mut win = open(&[&a, &b], cx);
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    assert_eq!(win.live(), vec![a.path().to_path_buf()]);
    assert_eq!(win.last_project(), Some(win.id.clone()));
    let repository = win
        .workspace
        .read_with(&win.cx, |w, _| w.repository_for_test());
    assert!(repository.is_none(), "a project is not a lone repository");
    let shown = win
        .cx
        .update(|_, cx| win.workspace.read(cx).active_repository_for_test(cx));
    assert_eq!(
        shown.map(|view| view.entity_id()),
        win.active().map(|view| view.entity_id()),
        "the workspace resolves to the session's active view"
    );
}

#[gpui::test]
fn switching_keeps_the_same_view_and_its_selection(cx: &mut TestAppContext) {
    let (a, b) = (repo("keep-a"), repo("keep-b"));
    let mut win = open(&[&a, &b], cx);
    let view_a = win.active().expect("A is shown");
    let history = view_a.read_with(&win.cx, |view, _| view.history());
    // The list takes the keyboard; ↓ selects the second row.
    let focus = history.read_with(&win.cx, |h, _| h.list_focus());
    win.cx.update(|window, cx| window.focus(&focus, cx));
    win.cx.simulate_keystrokes("down");
    win.cx.run_until_parked();
    assert_eq!(history.read_with(&win.cx, |h, _| h.selected_row()), Some(1));

    win.switch(b.path());
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    win.switch(a.path());
    let again = win.active().expect("A is shown again");
    assert_eq!(again.entity_id(), view_a.entity_id(), "A was rebuilt");
    assert_eq!(
        history.read_with(&win.cx, |h, _| h.selected_row()),
        Some(1),
        "the selection of A was lost"
    );
}

#[gpui::test]
fn a_parked_view_does_no_background_work(cx: &mut TestAppContext) {
    let (a, b) = (repo("park-a"), repo("park-b"));
    let mut win = open(&[&a, &b], cx);
    // The shown view fetches in the background and, once settled, watches.
    assert!(win.park_state(a.path()).active);
    assert!(win.park_state(a.path()).background_fetch);
    assert!(!win.park_state(a.path()).watch_root, "the watcher waits");
    win.cx.executor().advance_clock(Duration::from_millis(800));
    win.cx.run_until_parked();
    assert!(win.park_state(a.path()).watch_root, "settled, it watches");

    win.switch(b.path());
    let parked = win.park_state(a.path());
    assert!(!parked.active);
    assert!(!parked.background_fetch);
    assert!(!parked.watch_root);
    assert!(!parked.ci_timer);

    // The history's own redraws must not bring the watcher back.
    let view_a = win.view(a.path()).expect("A is parked, not dropped");
    let history = view_a.read_with(&win.cx, |view, _| view.history());
    history.update(&mut win.cx, |_, cx| cx.notify());
    win.cx.run_until_parked();
    win.cx.executor().advance_clock(Duration::from_secs(2));
    win.cx.run_until_parked();
    assert!(!win.park_state(a.path()).watch_root);

    // Back again: it fetches again and watches once settled.
    win.switch(a.path());
    let resumed = win.park_state(a.path());
    assert!(resumed.active && resumed.background_fetch);
    assert!(!resumed.watch_root, "quick switching starts no watcher");
    win.cx.executor().advance_clock(Duration::from_millis(800));
    win.cx.run_until_parked();
    assert!(win.park_state(a.path()).watch_root);
}

#[gpui::test]
fn window_activation_does_nothing_on_a_parked_view(cx: &mut TestAppContext) {
    let (a, b) = (repo("act-a"), repo("act-b"));
    let mut win = open(&[&a, &b], cx);
    win.switch(b.path());
    let parked = win.view(a.path()).expect("A is parked");
    let shown = win.view(b.path()).expect("B is shown");
    let before = win.park_state(a.path()).check_generation;
    let shown_before = win.park_state(b.path()).check_generation;
    win.cx.update(|window, cx| {
        parked.update(cx, |view, cx| view.on_window_activated_for_test(window, cx));
        shown.update(cx, |view, cx| view.on_window_activated_for_test(window, cx));
    });
    win.cx.run_until_parked();
    assert_eq!(win.park_state(a.path()).check_generation, before);
    assert!(
        win.park_state(b.path()).check_generation > shown_before,
        "the shown view must still check on activation"
    );
}

#[gpui::test]
fn the_least_recently_used_parked_view_is_dropped_at_the_cap(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("lru-a"), repo("lru-b"), repo("lru-c"));
    let mut win = open(&[&a, &b, &c], cx);
    win.session
        .update(&mut win.cx, |s, _| s.set_max_live_for_test(2));
    win.switch(b.path());
    assert_eq!(win.live().len(), 2);
    win.switch(c.path());
    assert_eq!(
        win.live(),
        vec![b.path().to_path_buf(), c.path().to_path_buf()],
        "A was the least recently used"
    );
    // A comes back as a new view (and drops B, now the oldest parked one).
    win.switch(a.path());
    assert_eq!(
        win.live(),
        vec![c.path().to_path_buf(), a.path().to_path_buf()]
    );
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
}

#[gpui::test]
fn eviction_skips_a_view_with_a_running_job(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("busy-a"), repo("busy-b"), repo("busy-c"));
    let mut win = open(&[&a, &b, &c], cx);
    win.session
        .update(&mut win.cx, |s, _| s.set_max_live_for_test(2));
    win.switch(b.path());
    let view_a = win.view(a.path()).expect("A is parked");
    view_a.update(&mut win.cx, |view, _| view.set_busy_for_test(true));
    win.switch(c.path());
    assert_eq!(
        win.live(),
        vec![a.path().to_path_buf(), c.path().to_path_buf()],
        "the busy A stays, the idle B goes"
    );
    // Nothing idle to drop: the cap is exceeded for a while.
    win.switch(b.path());
    let live = win.live();
    assert!(live.contains(&a.path().to_path_buf()));
    assert!(live.contains(&b.path().to_path_buf()));
}

#[gpui::test]
fn eviction_keeps_a_view_with_a_commit_message_draft(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("draft-a"), repo("draft-b"), repo("draft-c"));
    let mut win = open(&[&a, &b, &c], cx);
    win.session
        .update(&mut win.cx, |s, _| s.set_max_live_for_test(2));
    let view_a = win.active().expect("A is shown");
    // A blank message is no draft; typed text is.
    view_a.update(&mut win.cx, |view, cx| view.set_draft_for_test("  \n", cx));
    win.switch(b.path());
    view_a.update(&mut win.cx, |view, cx| {
        view.set_draft_for_test("wip: half a message", cx)
    });
    win.switch(c.path());
    assert_eq!(
        win.live(),
        vec![a.path().to_path_buf(), c.path().to_path_buf()],
        "A holds a draft and stays, the idle B goes"
    );
}

#[gpui::test]
fn a_resumed_view_picks_up_a_commit_made_while_it_was_parked(cx: &mut TestAppContext) {
    let (a, b) = (repo("resume-a"), repo("resume-b"));
    let mut win = open(&[&a, &b], cx);
    let view_a = win.active().expect("A is shown");
    let history = view_a.read_with(&win.cx, |view, _| view.history());
    assert_eq!(history.read_with(&win.cx, |h, _| h.commit_count()), 2);

    win.switch(b.path());
    commit(a.path(), "c.txt", "three");
    win.switch(a.path());
    win.cx.run_until_parked();
    assert_eq!(
        history.read_with(&win.cx, |h, _| h.commit_count()),
        3,
        "the commit made in a terminal did not appear after the switch"
    );
}

#[gpui::test]
fn a_project_never_touches_recent(cx: &mut TestAppContext) {
    let (a, b) = (repo("recent-a"), repo("recent-b"));
    let mut win = open(&[&a, &b], cx);
    win.switch(b.path());
    // A full reload of a parked view must not record it either.
    let view_a = win.view(a.path()).expect("A is parked");
    let history = view_a.read_with(&win.cx, |view, _| view.history());
    history.update(&mut win.cx, |history, cx| history.reload(cx));
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.recent(), 0);
}

#[gpui::test]
fn a_lone_repository_still_goes_to_recent(cx: &mut TestAppContext) {
    let a = repo("lone-a");
    let id = test_support::seed_project(cx, "web", &[a.path().to_path_buf()]);
    let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
    let path = a.path().to_path_buf();
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_repository(path, window, cx)
        })
    });
    cx.run_until_parked();
    cx.run_until_parked();
    let recent = cx.update(|_, cx| cx.global::<crate::AppSettings>().settings.recent.len());
    assert_eq!(recent, 1);
    drop(id);
}

#[gpui::test]
fn close_repository_in_a_project_returns_to_welcome(cx: &mut TestAppContext) {
    let (a, b) = (repo("close-a"), repo("close-b"));
    let mut win = open(&[&a, &b], cx);
    assert!(win.last_project().is_some());
    win.cx.update(|window, cx| {
        window.dispatch_action(Box::new(crate::workspace::CloseRepository), cx)
    });
    win.cx.run_until_parked();
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
    assert_eq!(win.last_project(), None);
}

#[gpui::test]
fn opening_a_repository_in_a_new_window_keeps_the_last_project(cx: &mut TestAppContext) {
    let (a, b) = (repo("newwin-a"), repo("newwin-b"));
    let mut win = open(&[&a, &b], cx);
    assert_eq!(win.last_project(), Some(win.id.clone()));
    let path = b.path().to_path_buf();
    win.cx.update(|window, cx| {
        win.workspace.update(cx, |workspace, cx| {
            workspace.open_repository_window(path, window, cx)
        })
    });
    win.cx.run_until_parked();
    assert_eq!(
        win.last_project(),
        Some(win.id.clone()),
        "the project is still the one to reopen"
    );
}

#[gpui::test]
fn repository_actions_reach_the_active_view(cx: &mut TestAppContext) {
    let (a, b) = (repo("act2-a"), repo("act2-b"));
    let mut win = open(&[&a, &b], cx);
    win.switch(b.path());
    let view_a = win.view(a.path()).expect("A is parked");
    let view_b = win.view(b.path()).expect("B is shown");
    assert!(view_b.read_with(&win.cx, |view, _| view.sidebar_open_for_test()));
    win.cx
        .update(|window, cx| window.dispatch_action(Box::new(crate::repo_view::ToggleSidebar), cx));
    win.cx.run_until_parked();
    assert!(!view_b.read_with(&win.cx, |view, _| view.sidebar_open_for_test()));
    assert!(view_a.read_with(&win.cx, |view, _| view.sidebar_open_for_test()));
}

#[gpui::test]
fn a_switch_is_refused_while_a_dialog_is_open(cx: &mut TestAppContext) {
    let (a, b) = (repo("modal-a"), repo("modal-b"));
    let mut win = open(&[&a, &b], cx);
    win.cx.update(|window, cx| {
        win.workspace.update(cx, |workspace, cx| {
            workspace.open_repository_dialog(window, cx)
        })
    });
    win.cx.run_until_parked();
    assert!(
        win.cx
            .update(|window, cx| ui::overlay::layer_count(window, cx))
            > 0
    );
    win.switch(b.path());
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    win.cx.update(ui::overlay::close_top);
    win.switch(b.path());
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
}

#[gpui::test]
fn a_switch_asked_from_inside_the_active_view_does_not_panic(cx: &mut TestAppContext) {
    let (a, b) = (repo("reent-a"), repo("reent-b"));
    let mut win = open(&[&a, &b], cx);
    let view_a = win.active().expect("A is shown");
    let weak = win.session.downgrade();
    let target = b.path().to_path_buf();
    win.cx.update(|window, cx| {
        view_a.update(cx, |_, cx| {
            ProjectSession::request_switch(&weak, target, window, cx);
        });
    });
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
}

#[gpui::test]
fn retry_git_rebuilds_the_active_view(cx: &mut TestAppContext) {
    let (a, b) = (repo("retry-a"), repo("retry-b"));
    let mut win = open(&[&a, &b], cx);
    let before = win.active().expect("A is shown").entity_id();
    win.cx.update(|window, cx| {
        win.workspace
            .update(cx, |workspace, cx| workspace.retry_git(window, cx))
    });
    for _ in 0..4 {
        win.cx.run_until_parked();
    }
    let after = win.active().expect("A is shown again");
    assert_ne!(after.entity_id(), before, "the view was not rebuilt");
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
}

#[gpui::test]
fn opening_a_repository_of_the_project_switches_to_it(cx: &mut TestAppContext) {
    let (a, b) = (repo("route-a"), repo("route-b"));
    let mut win = open(&[&a, &b], cx);
    let path = b.path().to_path_buf();
    win.cx.update(|window, cx| {
        win.workspace.update(cx, |workspace, cx| {
            workspace.open_repository(path, window, cx)
        })
    });
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.project_for_test().is_some()));
}

#[gpui::test]
fn leaving_the_project_opens_the_repository_alone(cx: &mut TestAppContext) {
    let (a, b) = (repo("leave-a"), repo("leave-b"));
    let other = repo("leave-other");
    let mut win = open(&[&a, &b], cx);
    let path = other.path().to_path_buf();
    win.cx.update(|window, cx| {
        win.workspace.update(cx, |workspace, cx| {
            workspace.leave_project_and_open(path, window, cx)
        })
    });
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.project_for_test().is_none()));
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.repository_for_test().is_some()));
    assert_eq!(win.last_project(), None);
    assert_eq!(win.recent(), 1);
}

#[gpui::test]
fn removing_the_shown_repository_from_the_project_shows_another(cx: &mut TestAppContext) {
    let (a, b) = (repo("rm-a"), repo("rm-b"));
    let mut win = open(&[&a, &b], cx);
    let (id, path) = (win.id.clone(), a.path().to_path_buf());
    win.cx.update(|_, cx| {
        crate::update_settings(cx, |settings| {
            projects::remove_repo(&mut settings.projects, &id, &path).expect("removable");
        })
    });
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert_eq!(win.live(), vec![b.path().to_path_buf()]);
}

#[gpui::test]
fn removing_the_project_returns_to_welcome(cx: &mut TestAppContext) {
    let (a, b) = (repo("del-a"), repo("del-b"));
    let mut win = open(&[&a, &b], cx);
    let id = win.id.clone();
    win.cx.update(|_, cx| {
        crate::update_settings(cx, |settings| {
            projects::remove_project(&mut settings.projects, &id);
        })
    });
    win.cx.run_until_parked();
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
}

#[gpui::test]
fn a_missing_folder_builds_no_view_and_can_be_removed(cx: &mut TestAppContext) {
    let b = repo("gone-b");
    let missing = std::env::temp_dir().join(format!("gitwarp-gone-{}", std::process::id()));
    let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
    assert!(win.live().is_empty(), "no view for a missing folder");
    assert!(win.active().is_none());
    assert!(win.cx.debug_bounds("project-remove-missing").is_some());

    win.session
        .update_in(&mut win.cx, |s, window, cx| s.remove_missing(window, cx));
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
}

#[gpui::test]
fn the_panel_lists_the_repositories_and_a_click_switches(cx: &mut TestAppContext) {
    let (a, b) = (repo("panel-a"), repo("panel-b"));
    let mut win = open(&[&a, &b], cx);
    assert!(win.cx.debug_bounds("project-panel").is_some());
    assert!(win.cx.debug_bounds("project-row-0").is_some());
    let second = win
        .cx
        .debug_bounds("project-row-1")
        .expect("the second row");
    win.cx
        .simulate_click(second.center(), gpui::Modifiers::default());
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
}

/// Sets the layout setting.
fn set_layout(win: &mut Window, layout: ProjectLayout) {
    win.cx
        .update(|_, cx| crate::update_settings(cx, |settings| settings.project_layout = layout));
    win.cx.run_until_parked();
    win.cx.run_until_parked();
}

/// Hides the tab of `path` through the settings, as the strip does.
fn hide(win: &mut Window, path: &Path) -> projects::HideTab {
    let (id, path) = (win.id.clone(), path.to_path_buf());
    let mut outcome = None;
    win.cx.update(|_, cx| {
        crate::update_settings(cx, |settings| {
            outcome = Some(projects::hide_tab(&mut settings.projects, &id, &path));
        })
    });
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    outcome.expect("the settings closure ran")
}

fn dispatch_cycle(win: &mut Window, forward: bool) {
    win.cx.update(|window, cx| {
        if forward {
            window.dispatch_action(Box::new(crate::workspace::NextProjectRepo), cx)
        } else {
            window.dispatch_action(Box::new(crate::workspace::PrevProjectRepo), cx)
        }
    });
    win.cx.run_until_parked();
    win.cx.run_until_parked();
}

#[gpui::test]
fn the_layout_setting_switches_the_panel_and_the_strip_live(cx: &mut TestAppContext) {
    let (a, b) = (repo("lay-a"), repo("lay-b"));
    let mut win = open(&[&a, &b], cx);
    assert!(win.cx.debug_bounds("project-panel").is_some());
    assert!(win.cx.debug_bounds("project-tabs").is_none());
    let before = win.active().expect("A is shown").entity_id();

    set_layout(&mut win, ProjectLayout::Tabs);
    assert!(win.cx.debug_bounds("project-panel").is_none());
    assert!(win.cx.debug_bounds("project-tabs").is_some());
    assert!(win.cx.debug_bounds("project-tab-0").is_some());
    assert!(win.cx.debug_bounds("project-tab-1").is_some());
    assert_eq!(
        win.active().expect("A is still shown").entity_id(),
        before,
        "a layout change must not rebuild the view"
    );

    set_layout(&mut win, ProjectLayout::Panel);
    assert!(win.cx.debug_bounds("project-panel").is_some());
    assert!(win.cx.debug_bounds("project-tabs").is_none());
}

#[gpui::test]
fn a_click_on_a_tab_switches_and_the_close_button_hides_it(cx: &mut TestAppContext) {
    let (a, b) = (repo("tab-a"), repo("tab-b"));
    let mut win = open(&[&a, &b], cx);
    set_layout(&mut win, ProjectLayout::Tabs);
    let second = win.cx.debug_bounds("project-tab-1").expect("tab B");
    win.cx
        .simulate_click(second.center(), gpui::Modifiers::default());
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));

    // The active tab shows its close button: hiding A leaves B alone.
    let first = win.cx.debug_bounds("project-tab-0").expect("tab A");
    win.cx
        .simulate_mouse_move(first.center(), None, gpui::Modifiers::default());
    let close = win
        .cx
        .debug_bounds("project-tab-close-0")
        .expect("A's close button");
    win.cx
        .simulate_click(close.center(), gpui::Modifiers::default());
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert!(win.cx.debug_bounds("project-tab-1").is_none());
    assert!(win.cx.debug_bounds("project-tab-0").is_some());
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert!(win.cx.debug_bounds("project-tabs-overflow").is_some());
    let hidden = win.cx.update(|_, cx| {
        crate::welcome_projects::with_projects(cx, |projects| projects[0].hidden_tabs.clone())
    });
    assert_eq!(hidden, vec![a.path().to_path_buf()]);
}

#[gpui::test]
fn a_middle_click_hides_a_tab(cx: &mut TestAppContext) {
    let (a, b) = (repo("mid-a"), repo("mid-b"));
    let mut win = open(&[&a, &b], cx);
    set_layout(&mut win, ProjectLayout::Tabs);
    let second = win.cx.debug_bounds("project-tab-1").expect("tab B");
    let position = second.center();
    win.cx
        .simulate_mouse_move(position, None, gpui::Modifiers::default());
    win.cx.simulate_mouse_down(
        position,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    win.cx.simulate_mouse_up(
        position,
        gpui::MouseButton::Middle,
        gpui::Modifiers::default(),
    );
    win.cx.run_until_parked();
    win.cx.run_until_parked();
    assert!(
        win.cx.debug_bounds("project-tab-1").is_none(),
        "the middle click did not hide the tab"
    );
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
}

#[gpui::test]
fn hiding_the_last_visible_tab_is_refused(cx: &mut TestAppContext) {
    let (a, b) = (repo("last-a"), repo("last-b"));
    let mut win = open(&[&a, &b], cx);
    set_layout(&mut win, ProjectLayout::Tabs);
    assert_eq!(hide(&mut win, a.path()), projects::HideTab::Hidden);
    assert_eq!(hide(&mut win, b.path()), projects::HideTab::LastVisible);
    assert!(win.cx.debug_bounds("project-tab-0").is_some());
    assert!(win.cx.debug_bounds("project-tab-1").is_none());
}

#[gpui::test]
fn ctrl_tab_cycles_the_visible_repositories(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("cyc-a"), repo("cyc-b"), repo("cyc-c"));
    let mut win = open(&[&a, &b, &c], cx);
    set_layout(&mut win, ProjectLayout::Tabs);
    assert_eq!(hide(&mut win, b.path()), projects::HideTab::Hidden);

    dispatch_cycle(&mut win, true);
    assert_eq!(win.active_path(), Some(c.path().to_path_buf()));
    dispatch_cycle(&mut win, true);
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    dispatch_cycle(&mut win, false);
    assert_eq!(win.active_path(), Some(c.path().to_path_buf()));
}

#[gpui::test]
fn the_panel_layout_cycles_every_repository(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("cycp-a"), repo("cycp-b"), repo("cycp-c"));
    let mut win = open(&[&a, &b, &c], cx);
    assert_eq!(hide(&mut win, b.path()), projects::HideTab::Hidden);
    dispatch_cycle(&mut win, true);
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    dispatch_cycle(&mut win, false);
    dispatch_cycle(&mut win, false);
    assert_eq!(win.active_path(), Some(c.path().to_path_buf()));
}

#[gpui::test]
fn cycling_outside_a_project_does_nothing(cx: &mut TestAppContext) {
    let a = repo("cyc-none");
    cx.update(ui::init).expect("ui::init");
    let (mut cx, workspace) = test_support::open_workspace(test_support::git(), cx);
    let path = a.path().to_path_buf();
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_repository(path, window, cx)
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.dispatch_action(Box::new(crate::workspace::NextProjectRepo), cx));
    cx.run_until_parked();
    assert!(workspace.read_with(&cx, |w, _| w.repository_for_test().is_some()));
}

#[gpui::test]
fn hiding_a_tab_keeps_the_views_and_the_active_repository(cx: &mut TestAppContext) {
    let (a, b) = (repo("keepv-a"), repo("keepv-b"));
    let mut win = open(&[&a, &b], cx);
    set_layout(&mut win, ProjectLayout::Tabs);
    win.switch(b.path());
    let view_a = win.view(a.path()).expect("A is parked");
    let view_b = win.view(b.path()).expect("B is shown");

    // The shown repository's own tab goes: it stays shown.
    assert_eq!(hide(&mut win, b.path()), projects::HideTab::Hidden);
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert_eq!(
        win.view(a.path()).map(|view| view.entity_id()),
        Some(view_a.entity_id())
    );
    assert_eq!(
        win.view(b.path()).map(|view| view.entity_id()),
        Some(view_b.entity_id())
    );
    assert_eq!(
        win.active().map(|view| view.entity_id()),
        Some(view_b.entity_id())
    );
    assert!(win.cx.debug_bounds("project-tab-1").is_none());
}

#[gpui::test]
fn the_missing_state_follows_the_layout(cx: &mut TestAppContext) {
    let b = repo("misl-b");
    let missing = std::env::temp_dir().join(format!("gitwarp-misl-{}", std::process::id()));
    let mut win = open_paths(&[missing, b.path().to_path_buf()], cx);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
    assert!(win.cx.debug_bounds("project-panel").is_some());
    set_layout(&mut win, ProjectLayout::Tabs);
    assert!(win.cx.debug_bounds("project-panel").is_none());
    assert!(win.cx.debug_bounds("project-tabs").is_some());
    assert!(win.cx.debug_bounds("project-remove-missing").is_some());
    set_layout(&mut win, ProjectLayout::Panel);
    assert!(win.cx.debug_bounds("project-panel").is_some());
}

#[gpui::test]
fn the_appearance_page_stores_the_layout(cx: &mut TestAppContext) {
    let (a, b) = (repo("app-a"), repo("app-b"));
    let mut win = open(&[&a, &b], cx);
    win.cx.update(|window, cx| {
        win.workspace.update(cx, |workspace, cx| {
            workspace.open_settings_at(crate::settings_ui::Page::Appearance, window, cx)
        })
    });
    win.cx.run_until_parked();
    assert!(
        win.cx
            .debug_bounds("settings-project-layout-segment-1")
            .is_some(),
        "the Repository switcher row has a Tabs segment"
    );
    assert!(win
        .cx
        .debug_bounds("settings-project-layout-segment-0")
        .is_some());
    // The group sits below the fold of the test window: scroll the page.
    win.cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(gpui::px(600.), gpui::px(300.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-400.))),
        ..Default::default()
    });
    win.cx.run_until_parked();
    let tabs = win
        .cx
        .debug_bounds("settings-project-layout-segment-1")
        .expect("the Tabs segment is still laid out");
    assert!(
        tabs.bottom() < gpui::px(620.),
        "scrolled into view: {tabs:?}"
    );
    win.cx
        .simulate_click(tabs.center(), gpui::Modifiers::default());
    win.cx.run_until_parked();
    let stored = win
        .cx
        .update(|_, cx| cx.global::<crate::AppSettings>().settings.project_layout);
    assert_eq!(stored, ProjectLayout::Tabs);
}

/// Clicks the element drawn under `selector`, then lets the effects run.
fn click(win: &mut Window, selector: &'static str) {
    let bounds = win
        .cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    win.cx
        .simulate_click(bounds.center(), gpui::Modifiers::default());
    settle(win);
}

fn settle(win: &mut Window) {
    for _ in 0..4 {
        win.cx.run_until_parked();
    }
}

fn changes_of(win: &mut Window, path: &Path) -> Option<usize> {
    let path = path.to_path_buf();
    win.cx.update(|_, cx| {
        win.session
            .read(cx)
            .status_for_test(&path, cx)
            .and_then(|status| status.summary())
            .map(|summary| summary.changes)
    })
}

#[gpui::test]
fn panel_rows_show_the_changes_glyph_of_a_dirty_repository(cx: &mut TestAppContext) {
    let (a, b) = (repo("glyph-a"), repo("glyph-b"));
    a.make_dirty();
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    assert_eq!(changes_of(&mut win, a.path()), Some(2));
    assert_eq!(changes_of(&mut win, b.path()), Some(0));
    assert!(win.cx.debug_bounds("project-row-tail-changes-0").is_some());
    assert!(
        win.cx.debug_bounds("project-row-tail-changes-1").is_none(),
        "a clean repository has no glyph"
    );
}

#[gpui::test]
fn tabs_show_the_changes_glyph_too(cx: &mut TestAppContext) {
    let (a, b) = (repo("tabglyph-a"), repo("tabglyph-b"));
    b.make_dirty();
    let mut win = open(&[&a, &b], cx);
    set_layout(&mut win, ProjectLayout::Tabs);
    settle(&mut win);
    assert!(win.cx.debug_bounds("project-tab-tail-changes-1").is_some());
    assert!(win.cx.debug_bounds("project-tab-tail-changes-0").is_none());
}

#[gpui::test]
fn a_missing_folder_reads_as_missing(cx: &mut TestAppContext) {
    let b = repo("miss-b");
    let missing = std::env::temp_dir().join(format!("gitwarp-miss-st-{}", std::process::id()));
    let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
    settle(&mut win);
    let status = win
        .cx
        .update(|_, cx| win.session.read(cx).status_for_test(&missing, cx));
    assert_eq!(status, Some(RepoStatus::Missing));
}

#[gpui::test]
fn the_overview_row_toggles_the_overview_and_history_leaves_it(cx: &mut TestAppContext) {
    let (a, b) = (repo("ov-a"), repo("ov-b"));
    let mut win = open(&[&a, &b], cx);
    assert!(win.cx.debug_bounds("project-overview").is_none());
    click(&mut win, "view-nav-overview");
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    assert!(win.cx.debug_bounds("project-overview").is_some());
    assert!(win.cx.debug_bounds("overview-row-1").is_some());
    // The same row leaves it again.
    click(&mut win, "view-nav-overview");
    assert!(!win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    click(&mut win, "view-nav-overview");
    click(&mut win, "view-nav-history");
    assert!(!win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    assert!(win.cx.debug_bounds("project-overview").is_none());
    // Picking a repository in the panel leaves it as well.
    click(&mut win, "view-nav-overview");
    click(&mut win, "project-row-1");
    assert!(!win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
}

#[gpui::test]
fn a_file_click_lands_on_the_changes_of_its_repository(cx: &mut TestAppContext) {
    let (a, b) = (repo("file-a"), repo("file-b"));
    a.make_dirty();
    b.make_dirty();
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    click(&mut win, "view-nav-overview");
    // B's second file is the untracked new.txt.
    click(&mut win, "overview-file-1-1");
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert!(!win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    let view = win.active().expect("B is shown");
    let (mode, selected) = view.read_with(&win.cx, |view, cx| view.centre_for_test(cx));
    assert_eq!(mode, crate::repo_view::ViewMode::Changes);
    assert_eq!(selected.as_deref(), Some("new.txt"));
}

#[gpui::test]
fn a_double_click_on_a_row_opens_that_repositorys_history(cx: &mut TestAppContext) {
    let (a, b) = (repo("dbl-a"), repo("dbl-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    click(&mut win, "view-nav-changes");
    click(&mut win, "view-nav-overview");
    let row = win.cx.debug_bounds("overview-row-1").expect("B's row");
    win.cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: row.center(),
        modifiers: gpui::Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    });
    win.cx.simulate_event(gpui::MouseUpEvent {
        button: gpui::MouseButton::Left,
        position: row.center(),
        modifiers: gpui::Modifiers::default(),
        click_count: 1,
    });
    settle(&mut win);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    win.cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: row.center(),
        modifiers: gpui::Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    win.cx.simulate_event(gpui::MouseUpEvent {
        button: gpui::MouseButton::Left,
        position: row.center(),
        modifiers: gpui::Modifiers::default(),
        click_count: 2,
    });
    settle(&mut win);
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert!(!win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));
    let view = win.active().expect("B is shown");
    let (mode, _) = view.read_with(&win.cx, |view, cx| view.centre_for_test(cx));
    assert_eq!(mode, crate::repo_view::ViewMode::History);
}

#[gpui::test]
fn switching_away_reads_the_repository_again(cx: &mut TestAppContext) {
    let (a, b) = (repo("refresh-a"), repo("refresh-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    assert_eq!(changes_of(&mut win, a.path()), Some(0));
    // Work happens in A while it is shown; the status only learns of it
    // when A is left.
    a.make_dirty();
    win.switch(b.path());
    settle(&mut win);
    assert_eq!(changes_of(&mut win, a.path()), Some(2));
}

#[gpui::test]
fn a_reload_of_the_shown_view_refreshes_its_status_after_a_pause(cx: &mut TestAppContext) {
    let (a, b) = (repo("debounce-a"), repo("debounce-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    a.make_dirty();
    let view = win.active().expect("A is shown");
    // The Changes view reads the work tree again, as the file watcher makes it.
    view.update(&mut win.cx, |view, cx| view.reload_changes_for_test(cx));
    settle(&mut win);
    win.cx.executor().advance_clock(Duration::from_millis(1100));
    settle(&mut win);
    assert_eq!(changes_of(&mut win, a.path()), Some(2));
}

#[gpui::test]
fn a_click_selects_a_row_and_a_group_header_folds_its_files(cx: &mut TestAppContext) {
    let (a, b) = (repo("sel-a"), repo("sel-b"));
    a.make_dirty();
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    click(&mut win, "view-nav-overview");
    let overview = win.session.read_with(&win.cx, |s, _| s.overview_for_test());
    click(&mut win, "overview-row-1");
    assert_eq!(
        overview.read_with(&win.cx, |o, _| o.selected_for_test().cloned()),
        Some(b.path().to_path_buf())
    );
    assert!(win.cx.debug_bounds("overview-file-0-0").is_some());
    click(&mut win, "overview-group-0");
    assert!(overview.read_with(&win.cx, |o, _| o.is_closed_for_test(a.path())));
    assert!(win.cx.debug_bounds("overview-file-0-0").is_none());
    click(&mut win, "overview-group-0");
    assert!(win.cx.debug_bounds("overview-file-0-0").is_some());
}

/// A repository with a remote it tracks.
fn tracked(name: &str) -> (TempRepo, test_support::BareRemote) {
    let repo = repo(name);
    let remote = test_support::BareRemote::new(name);
    repo.track(&remote);
    (repo, remote)
}

fn start_bulk_run(win: &mut Window, kind: BulkKind, ids: Option<Vec<PathBuf>>) {
    let weak = win.session.downgrade();
    win.cx
        .update(|window, cx| ProjectSession::request_bulk(&weak, kind, ids, window, cx));
}

fn toast_texts(win: &mut Window) -> Vec<String> {
    win.cx.update(|window, cx| {
        toast::toasts(window, cx)
            .into_iter()
            .map(|toast| toast.message.to_string())
            .collect()
    })
}

fn bulk_view(win: &mut Window) -> project_bulk::BulkView {
    win.session
        .read_with(&win.cx, |s, _| s.bulk_view_for_test())
}

fn dispatch(win: &mut Window, action: impl gpui::Action) {
    win.cx
        .update(|window, cx| window.dispatch_action(Box::new(action), cx));
    settle(win);
}

#[gpui::test]
fn the_project_menu_actions_reach_the_session(cx: &mut TestAppContext) {
    use crate::workspace::{
        AddRepositoryToProject, CloseProject, FetchAllRepos, OpenProjectOverview,
    };
    let ((a, _ra), (b, _rb)) = (tracked("menu-act-a"), tracked("menu-act-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);

    dispatch(&mut win, OpenProjectOverview);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.overview_active_for_test()));

    dispatch(&mut win, AddRepositoryToProject);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.add_dialog_for_test().is_some()));

    dispatch(&mut win, FetchAllRepos);
    let last = win
        .session
        .read_with(&win.cx, |s, _| s.last_bulk_for_test())
        .expect("Fetch All ran over the project");
    assert_eq!(last.kind, BulkKind::Fetch);
    assert_eq!(last.ids.len(), 2);

    dispatch(&mut win, CloseProject);
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
}

#[gpui::test]
fn cancelling_a_run_clears_the_running_states_and_says_so(cx: &mut TestAppContext) {
    let ((a, _ra), (b, _rb)) = (tracked("cancel-a"), tracked("cancel-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    start_bulk_run(&mut win, BulkKind::Pull, None);
    let view = bulk_view(&mut win);
    let run = view.active.expect("the run started");
    assert_eq!((run.kind, run.total), (BulkKind::Pull, 2));
    for path in [a.path(), b.path()] {
        assert_eq!(
            view.cells.get(path),
            Some(&project_bulk::CellState::Running(BulkKind::Pull))
        );
    }
    let shown = win.active().expect("A is shown");
    assert!(
        shown.read_with(&win.cx, |view, cx| view.network_busy(cx)),
        "the repository being processed is marked busy"
    );

    let weak = win.session.downgrade();
    win.cx
        .update(|window, cx| ProjectSession::request_cancel_bulk(&weak, window, cx));
    let view = bulk_view(&mut win);
    assert!(view.active.is_none());
    assert!(view.cells.is_empty(), "no repository keeps a running state");
    assert!(
        shown.read_with(&win.cx, |view, cx| view.network_busy(cx)),
        "the repository stays locked until its git process has stopped"
    );
    assert!(toast_texts(&mut win).contains(&"Pull cancelled".to_owned()));

    // What the cancelled jobs report afterwards is ignored, and unlocks.
    settle(&mut win);
    assert!(!shown.read_with(&win.cx, |view, cx| view.network_busy(cx)));
    assert!(bulk_view(&mut win).cells.is_empty());
    let texts = toast_texts(&mut win);
    assert_eq!(
        texts.iter().filter(|text| text.contains("Pull")).count(),
        1,
        "only the cancelled toast: {texts:?}"
    );
}

#[gpui::test]
fn the_selection_changes_the_labels_of_the_bulk_buttons(cx: &mut TestAppContext) {
    let (a, b) = (repo("label-a"), repo("label-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    let overview = win.session.read_with(&win.cx, |s, _| s.overview_for_test());
    let labels = |win: &mut Window| {
        overview.read_with(&win.cx, |overview, cx| overview.button_labels_for_test(cx))
    };
    assert_eq!(labels(&mut win), ["Fetch all", "Pull all", "Push all"]);
    let toggle = |win: &mut Window, path: &Path| {
        let path = path.to_path_buf();
        overview.update(&mut win.cx, |overview, cx| {
            overview.toggle_checked_for_test(&path, cx)
        });
    };
    toggle(&mut win, a.path());
    assert_eq!(
        labels(&mut win),
        ["Fetch 1 selected", "Pull 1 selected", "Push 1 selected"]
    );
    // Everything checked is no subset: back to "all".
    toggle(&mut win, b.path());
    assert_eq!(labels(&mut win), ["Fetch all", "Pull all", "Push all"]);
    assert_eq!(
        overview.read_with(&win.cx, |o, _| o.checked_for_test()),
        [a.path().to_path_buf(), b.path().to_path_buf()]
    );
}

#[gpui::test]
fn a_run_of_one_parked_repository_ends_with_its_name_and_message(cx: &mut TestAppContext) {
    let ((a, _ra), (b, _rb)) = (tracked("one-a"), tracked("one-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    start_bulk_run(
        &mut win,
        BulkKind::Fetch,
        Some(vec![b.path().to_path_buf()]),
    );
    settle(&mut win);
    let name = repo_name(b.path());
    assert!(
        toast_texts(&mut win).contains(&format!("{name}: Up to date")),
        "{:?}",
        toast_texts(&mut win)
    );
    let view = bulk_view(&mut win);
    assert!(view.active.is_none());
    assert_eq!(
        view.cells.get(b.path()),
        Some(&project_bulk::CellState::Done(RepoOutcome::UpToDate(
            "Up to date".to_owned()
        )))
    );
    assert!(!view.cells.contains_key(a.path()), "A took no part");
    let shown = win.active().expect("A is shown");
    assert!(!shown.read_with(&win.cx, |view, cx| view.network_busy(cx)));
}

/// Shows `path` without waiting for anything (a probe would let the run end).
fn activate_now(win: &mut Window, path: &Path) {
    let path = path.to_path_buf();
    let session = win.session.clone();
    win.cx
        .update(|window, cx| session.update(cx, |session, cx| session.activate(path, window, cx)));
}

#[gpui::test]
fn a_view_built_during_a_bulk_run_is_marked_busy(cx: &mut TestAppContext) {
    let ((a, _ra), (b, _rb)) = (tracked("late-a"), tracked("late-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    start_bulk_run(&mut win, BulkKind::Pull, None);
    assert!(win.view(b.path()).is_none(), "B has no view yet");
    activate_now(&mut win, b.path());
    let view = win.view(b.path()).expect("B's view was built");
    assert!(
        view.read_with(&win.cx, |view, cx| view.network_busy(cx)),
        "a second git process could start in B"
    );
    settle(&mut win);
    assert!(!view.read_with(&win.cx, |view, cx| view.network_busy(cx)));
}

#[gpui::test]
fn fetch_all_counts_as_the_views_last_fetch(cx: &mut TestAppContext) {
    let ((a, _ra), (b, _rb)) = (tracked("lf-a"), tracked("lf-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    let view = win.active().expect("A is shown");
    assert!(view
        .read_with(&win.cx, |v, _| v.last_fetch_for_test())
        .is_none());
    start_bulk_run(&mut win, BulkKind::Fetch, None);
    settle(&mut win);
    assert!(
        view.read_with(&win.cx, |v, _| v.last_fetch_for_test())
            .is_some(),
        "a switch back would fetch again"
    );
}

#[gpui::test]
fn a_new_run_skips_a_repository_whose_cancelled_job_still_stops(cx: &mut TestAppContext) {
    let ((a, _ra), (b, _rb)) = (tracked("drain-a"), tracked("drain-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    start_bulk_run(&mut win, BulkKind::Pull, None);
    let weak = win.session.downgrade();
    win.cx
        .update(|window, cx| ProjectSession::request_cancel_bulk(&weak, window, cx));
    start_bulk_run(&mut win, BulkKind::Fetch, None);
    settle(&mut win);
    let last = win
        .session
        .read_with(&win.cx, |s, _| s.last_bulk_for_test())
        .expect("the second run ended");
    assert_eq!(last.kind, BulkKind::Fetch);
    assert!(
        last.results
            .iter()
            .all(|(_, outcome)| matches!(outcome, RepoOutcome::Skipped(_))),
        "{:?}",
        last.results
    );
    // Once the cancelled jobs ended, the views are free again.
    let shown = win.active().expect("A is shown");
    assert!(!shown.read_with(&win.cx, |view, cx| view.network_busy(cx)));
    let draining = win
        .session
        .read_with(&win.cx, |s, _| s.bulk.is_draining(a.path()));
    assert!(!draining);
}

#[gpui::test]
fn retry_failed_runs_only_the_failed_repositories(cx: &mut TestAppContext) {
    let ((a, _ra), (b, rb)) = (tracked("retry-a"), tracked("retry-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    // B's remote vanishes: pulling it fails, A's pull is up to date.
    let moved = rb.path().with_extension("moved");
    std::fs::rename(rb.path(), &moved).unwrap();
    start_bulk_run(&mut win, BulkKind::Pull, None);
    settle(&mut win);
    let last = win
        .session
        .read_with(&win.cx, |s, _| s.last_bulk_for_test())
        .expect("the run ended");
    assert_eq!(last.ids, [a.path().to_path_buf(), b.path().to_path_buf()]);
    assert_eq!(
        project_bulk::retry_failed(&last.results),
        [b.path().to_path_buf()]
    );
    let texts = toast_texts(&mut win);
    assert!(
        texts.contains(&"Pulled 0 of 2 · 1 up to date · 0 skipped · 1 failed".to_owned()),
        "{texts:?}"
    );
    let has_details = win.cx.update(|window, cx| {
        toast::toasts(window, cx).iter().any(|toast| {
            toast
                .body
                .as_ref()
                .and_then(|body| body.action.as_ref())
                .is_some_and(|action| action.label == "Details")
        })
    });
    assert!(has_details, "the summary toast offers Details");
    // The failed repository (not the other one) carries the error glyph.
    assert!(win.cx.debug_bounds("project-row-tail-failed-1").is_some());
    assert!(win.cx.debug_bounds("project-row-tail-failed-0").is_none());
    set_layout(&mut win, ProjectLayout::Tabs);
    assert!(win.cx.debug_bounds("project-tab-tail-failed-1").is_some());
    set_layout(&mut win, ProjectLayout::Panel);

    // The remote is back; retrying touches B alone.
    std::fs::rename(&moved, rb.path()).unwrap();
    let a_before = bulk_view(&mut win).cells.get(a.path()).cloned();
    start_bulk_run(
        &mut win,
        BulkKind::Pull,
        Some(project_bulk::retry_failed(&last.results)),
    );
    settle(&mut win);
    let again = win
        .session
        .read_with(&win.cx, |s, _| s.last_bulk_for_test())
        .expect("the retry ended");
    assert_eq!(again.ids, [b.path().to_path_buf()]);
    assert!(!again.results[0].1.is_failed());
    assert!(
        win.cx.debug_bounds("project-row-tail-failed-1").is_none(),
        "a later successful run clears the glyph"
    );
    assert_eq!(bulk_view(&mut win).cells.get(a.path()).cloned(), a_before);
}

#[gpui::test]
fn a_second_run_is_refused_while_one_goes(cx: &mut TestAppContext) {
    let ((a, _ra), (b, _rb)) = (tracked("busy2-a"), tracked("busy2-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    start_bulk_run(&mut win, BulkKind::Fetch, None);
    start_bulk_run(&mut win, BulkKind::Pull, None);
    assert_eq!(
        bulk_view(&mut win).active.map(|run| run.kind),
        Some(BulkKind::Fetch)
    );
    assert!(toast_texts(&mut win).contains(&"Another operation is running".to_owned()));
    settle(&mut win);
    assert!(bulk_view(&mut win).active.is_none());
}

#[gpui::test]
fn the_panel_header_has_fetch_all_and_pull_all(cx: &mut TestAppContext) {
    let (a, b) = (repo("hdr-a"), repo("hdr-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    assert!(win.cx.debug_bounds("project-panel-fetch-all").is_some());
    assert!(win.cx.debug_bounds("project-panel-pull-all").is_some());
    set_layout(&mut win, ProjectLayout::Tabs);
    assert!(win.cx.debug_bounds("project-tabs-fetch-all").is_some());
    assert!(win.cx.debug_bounds("project-tabs-pull-all").is_some());
}

/* ----------------------- project management ----------------------- */

/// A folder for scanned repositories, removed on drop.
struct Tree(PathBuf);

impl Tree {
    fn new(name: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("gitwarp-tree-{name}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create the tree");
        Self(projects::canonical_root(&root))
    }

    /// A repository with a commit at `name` below the folder.
    fn repo(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        git_core::Repo::init(test_support::git(), &path).expect("init");
        commit(&path, "a.txt", "one");
        path
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_action(win: &mut Window, action: ProjectAction) {
    let weak = win.session.downgrade();
    win.cx
        .update(|window, cx| ProjectSession::request_action(&weak, action, window, cx));
    settle(win);
}

fn stored_project(win: &mut Window) -> ProjectRecord {
    let id = win.id.clone();
    win.cx.update(|_, cx| {
        crate::welcome_projects::with_projects(cx, |projects| {
            projects
                .iter()
                .find(|project| project.id == id)
                .cloned()
                .expect("the project is stored")
        })
    })
}

fn stored_paths(win: &mut Window) -> Vec<PathBuf> {
    stored_project(win)
        .repos
        .into_iter()
        .map(|repo| repo.path)
        .collect()
}

fn found(win: &mut Window) -> Vec<PathBuf> {
    win.session.read_with(&win.cx, |s, _| s.found_for_test())
}

#[gpui::test]
fn removing_the_last_repository_is_refused(cx: &mut TestAppContext) {
    let a = repo("last-a");
    let mut win = open(&[&a], cx);
    let path = a.path().to_path_buf();
    win.session
        .update_in(&mut win.cx, |s, window, cx| s.remove_repo(path, window, cx));
    settle(&mut win);
    assert!(toast_texts(&mut win).contains(
        &"A project keeps at least one repository. Remove the project instead.".to_owned()
    ));
    assert_eq!(stored_paths(&mut win), vec![a.path().to_path_buf()]);
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
}

#[gpui::test]
fn removing_the_shown_repository_switches_to_another_and_says_so(cx: &mut TestAppContext) {
    let (a, b) = (repo("rmc-a"), repo("rmc-b"));
    let mut win = open(&[&a, &b], cx);
    let path = a.path().to_path_buf();
    let name = repo_name(&path);
    win.session
        .update_in(&mut win.cx, |s, window, cx| s.remove_repo(path, window, cx));
    settle(&mut win);
    assert!(toast_texts(&mut win).contains(&format!(
        "Removed {name} from web. The folder on disk is not touched."
    )));
    assert_eq!(stored_paths(&mut win), vec![b.path().to_path_buf()]);
    assert_eq!(win.active_path(), Some(b.path().to_path_buf()));
    assert!(a.path().is_dir(), "the folder on disk stays");
}

#[gpui::test]
fn the_add_dialog_enables_its_button_only_for_a_valid_folder(cx: &mut TestAppContext) {
    let (a, b) = (repo("add-a"), repo("add-b"));
    let plain = std::env::temp_dir().join(format!("gitwarp-plain-{}", std::process::id()));
    std::fs::create_dir_all(&plain).expect("create the plain folder");
    let mut win = open(&[&a], cx);
    run_action(&mut win, ProjectAction::AddRepo);
    let dialog = win
        .session
        .read_with(&win.cx, |s, _| s.add_dialog_for_test())
        .expect("the dialog is open");
    let can_add = |win: &mut Window| dialog.read_with(&win.cx, |d, _| d.can_add());
    assert!(!can_add(&mut win), "nothing typed yet");

    for (folder, expected) in [
        (plain.clone(), false),
        (a.path().to_path_buf(), false),
        (b.path().to_path_buf(), true),
    ] {
        dialog.update(&mut win.cx, |d, cx| d.set_folder(folder, cx));
        settle(&mut win);
        assert_eq!(can_add(&mut win), expected);
    }

    // Adding appends the row and reads its status; the window stays put.
    win.cx
        .update(|window, cx| dialog.update(cx, |d, cx| d.submit(window, cx)));
    settle(&mut win);
    let added = projects::canonical_root(b.path());
    assert_eq!(
        stored_paths(&mut win),
        vec![a.path().to_path_buf(), added.clone()]
    );
    assert_eq!(win.active_path(), Some(a.path().to_path_buf()));
    assert!(win
        .cx
        .update(|_, cx| win.session.read(cx).status_for_test(&added, cx))
        .is_some());
    let name = repo_name(&added);
    assert!(toast_texts(&mut win).contains(&format!("Added {name} to web")));
    let _ = std::fs::remove_dir_all(&plain);
}

/// A repository stored through a symlink (as macOS `/var` is) is still
/// recognised as already in the project.
#[cfg(unix)]
#[gpui::test]
fn the_add_dialog_sees_a_repository_stored_through_a_symlink(cx: &mut TestAppContext) {
    let a = repo("add-link");
    let link = std::env::temp_dir().join(format!("gitwarp-link-{}", std::process::id()));
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink(a.path(), &link).expect("create the symlink");
    let mut win = open_paths(std::slice::from_ref(&link), cx);
    run_action(&mut win, ProjectAction::AddRepo);
    let dialog = win
        .session
        .read_with(&win.cx, |s, _| s.add_dialog_for_test())
        .expect("the dialog is open");
    dialog.update(&mut win.cx, |d, cx| {
        d.set_folder(a.path().to_path_buf(), cx)
    });
    settle(&mut win);
    assert!(!dialog.read_with(&win.cx, |d, _| d.can_add()));
    let _ = std::fs::remove_file(&link);
}

#[gpui::test]
fn a_rescan_shows_the_banner_and_add_adds_the_new_repository(cx: &mut TestAppContext) {
    let tree = Tree::new("rescan");
    let a = tree.repo("a");
    let mut win = open_in(Some(tree.0.clone()), std::slice::from_ref(&a), cx);
    assert!(found(&mut win).is_empty(), "nothing is new yet");
    assert!(win.cx.debug_bounds("project-found").is_none());

    let b = tree.repo("b");
    run_action(&mut win, ProjectAction::Rescan);
    assert_eq!(found(&mut win), vec![b.clone()]);
    assert!(win.cx.debug_bounds("project-found").is_some());
    let texts = toast_texts(&mut win);
    assert!(texts.iter().any(|text| text.starts_with("Scanning ")));
    assert!(texts.contains(&"1 new repository found".to_owned()));

    run_action(&mut win, ProjectAction::AddFound);
    let dialog = win
        .session
        .read_with(&win.cx, |s, _| s.found_dialog_for_test())
        .expect("the dialog is open");
    win.cx
        .update(|window, cx| dialog.update(cx, |d, cx| d.submit(window, cx)));
    settle(&mut win);
    assert_eq!(stored_paths(&mut win), vec![a.clone(), b.clone()]);
    assert!(found(&mut win).is_empty());
    assert!(win.cx.debug_bounds("project-found").is_none());
    assert_eq!(win.active_path(), Some(a));
}

#[gpui::test]
fn dismissing_the_banner_persists_and_hides_those_repositories(cx: &mut TestAppContext) {
    let tree = Tree::new("dismiss");
    let a = tree.repo("a");
    let mut win = open_in(Some(tree.0.clone()), &[a], cx);
    let b = tree.repo("b");
    run_action(&mut win, ProjectAction::Rescan);
    assert_eq!(found(&mut win), vec![b.clone()]);

    run_action(&mut win, ProjectAction::DismissFound);
    assert!(found(&mut win).is_empty());
    assert_eq!(stored_project(&mut win).dismissed_found, vec![b]);

    run_action(&mut win, ProjectAction::Rescan);
    assert!(found(&mut win).is_empty(), "dismissed stays out");
    assert!(toast_texts(&mut win).contains(&"No new repositories".to_owned()));
}

#[gpui::test]
fn the_scan_on_open_is_silent_and_shows_the_banner(cx: &mut TestAppContext) {
    let tree = Tree::new("onopen");
    let a = tree.repo("a");
    let b = tree.repo("b");
    let mut win = open_in(Some(tree.0.clone()), &[a], cx);
    settle(&mut win);
    assert_eq!(found(&mut win), vec![b]);
    assert!(win.cx.debug_bounds("project-found").is_some());
    assert!(
        toast_texts(&mut win).is_empty(),
        "no toast for the silent scan"
    );
}

#[gpui::test]
fn locate_relocates_a_missing_repository_and_shows_it_live(cx: &mut TestAppContext) {
    let (b, c) = (repo("loc-b"), repo("loc-c"));
    let missing = std::env::temp_dir().join(format!("gitwarp-loc-gone-{}", std::process::id()));
    let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
    assert!(win.cx.debug_bounds("project-locate-missing").is_some());

    // A folder that is no repository is refused.
    let plain = std::env::temp_dir();
    win.session.update_in(&mut win.cx, |s, window, cx| {
        s.finish_locate(
            missing.clone(),
            plain,
            LocateOutcome::NotRepository,
            window,
            cx,
        )
    });
    settle(&mut win);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.shows_missing_for_test()));

    let root = c.path().to_path_buf();
    let (old, picked) = (missing.clone(), root.clone());
    win.session.update_in(&mut win.cx, |s, window, cx| {
        s.finish_locate(
            old,
            picked.clone(),
            LocateOutcome::Repository(picked),
            window,
            cx,
        )
    });
    settle(&mut win);
    assert_eq!(
        stored_paths(&mut win),
        vec![root.clone(), b.path().to_path_buf()]
    );
    assert!(!win
        .session
        .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
    assert_eq!(win.active_path(), Some(root.clone()));
    assert!(toast_texts(&mut win)
        .iter()
        .any(|text| text.starts_with(&format!("Located {}: ", repo_name(&root)))));
}

#[test]
fn the_rescan_toast_carries_the_truncated_note() {
    assert_eq!(
        rescan_toast_text("No new repositories", false),
        "No new repositories"
    );
    let text = rescan_toast_text("No new repositories", true);
    assert!(text.starts_with("No new repositories "), "{text}");
    assert!(text.contains("the scan stopped early"), "{text}");
}

#[gpui::test]
fn a_truncated_manual_rescan_says_so_in_its_toast(cx: &mut TestAppContext) {
    let (a, b) = (repo("trunc-a"), repo("trunc-b"));
    let mut win = open(&[&a, &b], cx);
    win.session.update_in(&mut win.cx, |s, window, cx| {
        let generation = s.rescan_generation;
        s.finish_rescan(
            generation,
            Scanned::Repos {
                repos: Vec::new(),
                truncated: true,
            },
            true,
            window,
            cx,
        )
    });
    let texts = toast_texts(&mut win);
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("No new repositories ")
                && text.contains("the scan stopped early")),
        "{texts:?}"
    );
}

#[gpui::test]
fn locating_onto_a_folder_of_the_project_is_a_duplicate_error(cx: &mut TestAppContext) {
    let b = repo("locdup-b");
    let missing = std::env::temp_dir().join(format!("gitwarp-locdup-gone-{}", std::process::id()));
    let mut win = open_paths(&[missing.clone(), b.path().to_path_buf()], cx);
    let root = b.path().to_path_buf();
    let picked = root.clone();
    let old = missing.clone();
    win.session.update_in(&mut win.cx, |s, window, cx| {
        s.finish_locate(
            old,
            picked.clone(),
            LocateOutcome::Repository(picked),
            window,
            cx,
        )
    });
    settle(&mut win);
    assert_eq!(stored_paths(&mut win), vec![missing, root.clone()]);
    assert!(win
        .session
        .read_with(&win.cx, |s, _| s.shows_missing_for_test()));
    let texts = toast_texts(&mut win);
    assert!(
        texts.contains(&format!("{} is already in this project.", repo_name(&root))),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|text| text.starts_with("Located")));
}

#[gpui::test]
fn a_run_with_no_runnable_repository_says_why(cx: &mut TestAppContext) {
    let gone = |tag: &str| {
        std::env::temp_dir().join(format!("gitwarp-allgone-{tag}-{}", std::process::id()))
    };
    let mut win = open_paths(&[gone("a"), gone("b")], cx);
    start_bulk_run(&mut win, BulkKind::Fetch, None);
    settle(&mut win);
    let texts = toast_texts(&mut win);
    assert!(
        texts
            .iter()
            .any(|text| text.contains("cannot start: all folders are missing")),
        "{texts:?}"
    );
    assert!(!bulk_view(&mut win).busy());
}

#[gpui::test]
fn remove_project_from_the_window_returns_to_welcome(cx: &mut TestAppContext) {
    let (a, b) = (repo("rp-a"), repo("rp-b"));
    let mut win = open(&[&a, &b], cx);
    run_action(&mut win, ProjectAction::RemoveProject);
    assert!(
        win.workspace
            .read_with(&win.cx, |w, _| w.welcome_for_test().is_none()),
        "nothing happens before the confirmation"
    );
    win.cx.update(crate::confirm_dialog::confirm_last_for_test);
    settle(&mut win);
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
    assert!(win.cx.update(|_, cx| {
        crate::welcome_projects::with_projects(cx, <[ProjectRecord]>::is_empty)
    }));
    assert_eq!(win.last_project(), None);
}

#[gpui::test]
fn close_project_returns_to_welcome_and_keeps_the_project(cx: &mut TestAppContext) {
    let (a, b) = (repo("cp-a"), repo("cp-b"));
    let mut win = open(&[&a, &b], cx);
    run_action(&mut win, ProjectAction::Close);
    assert!(win
        .workspace
        .read_with(&win.cx, |w, _| w.welcome_for_test().is_some()));
    assert_eq!(
        win.cx
            .update(|_, cx| { crate::welcome_projects::with_projects(cx, <[ProjectRecord]>::len) }),
        1
    );
}

#[gpui::test]
fn the_project_menu_lists_its_entries_by_context(cx: &mut TestAppContext) {
    let tree = Tree::new("menu");
    let a = tree.repo("a");
    let mut win = open_in(Some(tree.0.clone()), std::slice::from_ref(&a), cx);
    let labels = |win: &mut Window, top: bool| -> Vec<String> {
        let entries = win.session.update_in(&mut win.cx, |s, _, cx| {
            let chrome = s.chrome(cx);
            project_panel::project_entries(&chrome, top, cx)
        });
        entries
            .into_iter()
            .filter_map(|entry| match entry {
                ui::MenuEntry::Item(item) => Some(item.label.to_string()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        labels(&mut win, false),
        [
            "Push all",
            "Add repository…",
            "Rescan folder",
            "Rename project…",
            "Open overview",
            "Switch Project…",
            "Close project",
            "Remove project…"
        ]
    );
    let top = labels(&mut win, true);
    assert_eq!(&top[..3], ["Fetch all", "Pull all", "Push all"]);

    // Without a folder there is nothing to rescan.
    let b = repo("menu-b");
    let mut win = open(&[&b], cx);
    assert!(!labels(&mut win, false).contains(&"Rescan folder".to_owned()));
}

#[gpui::test]
fn the_tab_layout_has_a_plus_button_and_the_banner_moves_to_the_overview(cx: &mut TestAppContext) {
    let tree = Tree::new("tabsban");
    let a = tree.repo("a");
    let b = tree.repo("b");
    let mut win = open_in(Some(tree.0.clone()), &[a], cx);
    settle(&mut win);
    assert_eq!(found(&mut win), vec![b]);
    set_layout(&mut win, ProjectLayout::Tabs);
    assert!(win.cx.debug_bounds("project-tabs-add").is_some());
    assert!(
        win.cx.debug_bounds("project-found").is_none(),
        "no panel, no banner outside the Overview"
    );
    let weak = win.session.downgrade();
    win.cx
        .update(|window, cx| ProjectSession::request_overview(&weak, true, window, cx));
    settle(&mut win);
    assert!(win.cx.debug_bounds("project-found").is_some());
}

#[gpui::test]
fn pushes_of_one_cycle_reach_the_shown_view_once(cx: &mut TestAppContext) {
    let (a, b) = (repo("co-a"), repo("co-b"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    let before = win.session.read_with(&win.cx, |s, _| s.flushes_for_test());
    win.session.update_in(&mut win.cx, |session, _, cx| {
        for _ in 0..5 {
            session.push_chrome(cx);
        }
    });
    settle(&mut win);
    let after = win.session.read_with(&win.cx, |s, _| s.flushes_for_test());
    assert_eq!(after - before, 1, "five requests, one flush");
}

#[gpui::test]
fn a_parked_view_gets_the_current_chrome_when_it_is_shown(cx: &mut TestAppContext) {
    let (a, b, c) = (repo("pk-a"), repo("pk-b"), repo("pk-c"));
    let mut win = open(&[&a, &b], cx);
    settle(&mut win);
    win.switch(b.path());
    settle(&mut win);
    let parked = win.view(a.path()).expect("A is parked, built");
    let rows = |win: &mut Window, view: &Entity<RepositoryView>| {
        view.read_with(&win.cx, |view, _| view.project_rows_for_test())
    };
    assert_eq!(rows(&mut win, &parked), Some((a.path().to_path_buf(), 2)));
    let added = vec![c.path().to_path_buf()];
    win.cx.update(|window, cx| {
        win.session
            .update(cx, |session, cx| session.add_repos(added, window, cx))
    });
    settle(&mut win);
    let shown = win.active().expect("B is shown");
    assert_eq!(rows(&mut win, &shown), Some((b.path().to_path_buf(), 3)));
    assert_eq!(
        rows(&mut win, &parked),
        Some((a.path().to_path_buf(), 2)),
        "a parked view is not pushed to"
    );
    win.switch(a.path());
    settle(&mut win);
    assert_eq!(rows(&mut win, &parked), Some((a.path().to_path_buf(), 3)));
}
