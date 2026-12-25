use super::render::status_letter;
use super::*;
use crate::diff_rows::{diff_width, split_width};
use crate::test_support::run_git as git;

#[test]
fn counters_split_the_subject_from_the_body() {
    assert_eq!(message_counters(""), (0, 0));
    assert_eq!(message_counters("subject"), (7, 0));
    assert_eq!(message_counters("subject\n\nbody line\nx"), (7, 9));
    assert_eq!(message_counters("привет"), (6, 0));
}

#[test]
fn untracked_files_keep_gits_question_mark() {
    let file = WorkingFile {
        kind: ChangeKind::Added,
        old_path: None,
        path: "new.txt".into(),
        added: 1,
        deleted: 0,
        binary: false,
        untracked: true,
    };
    assert_eq!(status_letter(&file), '?');
}

#[test]
fn locate_prefers_a_side_and_falls_back_to_the_others() {
    let status = WorkingStatus {
        staged: vec![working_file("b.txt", ChangeKind::Added, false)],
        unstaged: vec![
            working_file("a.txt", ChangeKind::Modified, false),
            working_file("b.txt", ChangeKind::Modified, false),
        ],
        ..WorkingStatus::default()
    };
    let at = |side, index| Some(Selection { side, index });
    assert_eq!(
        locate(&status, Side::Unstaged, "b.txt"),
        at(Side::Unstaged, 1)
    );
    assert_eq!(locate(&status, Side::Staged, "b.txt"), at(Side::Staged, 0));
    assert_eq!(
        locate(&status, Side::Staged, "a.txt"),
        at(Side::Unstaged, 0)
    );
    assert_eq!(locate(&status, Side::Unstaged, "gone.txt"), None);
}

#[test]
fn change_counts_are_empty_without_a_status() {
    assert_eq!(change_counts(None), ChangeCounts::default());
    assert!(change_counts(Some(&WorkingStatus::default())).is_empty());
}

#[test]
fn change_counts_group_paths_by_kind() {
    let status = WorkingStatus {
        staged: vec![
            working_file("a.txt", ChangeKind::Added, false),
            working_file("b.txt", ChangeKind::Deleted, false),
        ],
        unstaged: vec![
            working_file("c.txt", ChangeKind::Added, true),
            working_file("d.txt", ChangeKind::Modified, false),
            working_file("e.txt", ChangeKind::Renamed, false),
            working_file("f.txt", ChangeKind::Other('U'), false),
        ],
        ..WorkingStatus::default()
    };
    assert_eq!(
        change_counts(Some(&status)),
        ChangeCounts {
            added: 2,
            modified: 3,
            deleted: 1,
        }
    );
}

#[test]
fn change_counts_count_a_path_on_both_sides_once() {
    let status = WorkingStatus {
        staged: vec![
            working_file("a.txt", ChangeKind::Added, false),
            working_file("b.txt", ChangeKind::Deleted, false),
        ],
        unstaged: vec![
            working_file("a.txt", ChangeKind::Modified, false),
            working_file("b.txt", ChangeKind::Modified, false),
        ],
        ..WorkingStatus::default()
    };
    // The work tree's kind wins: both paths count as modified, once each.
    assert_eq!(
        change_counts(Some(&status)),
        ChangeCounts {
            added: 0,
            modified: 2,
            deleted: 0,
        }
    );
}

#[test]
fn conflicted_paths_count_once_as_modified() {
    let status = WorkingStatus {
        conflicted: vec![working_file("c.txt", ChangeKind::Other('U'), false)],
        ..WorkingStatus::default()
    };
    assert_eq!(
        change_counts(Some(&status)),
        ChangeCounts {
            added: 0,
            modified: 1,
            deleted: 0,
        }
    );
}

#[test]
fn the_merge_banner_warns_until_the_last_conflict_is_gone() {
    assert_eq!(merge_banner_kind(2), BannerKind::Warn);
    assert_eq!(merge_banner_kind(1), BannerKind::Warn);
    assert_eq!(merge_banner_kind(0), BannerKind::Info);
}

#[test]
fn an_untouched_prefill_is_cleared_but_an_edited_one_is_kept() {
    let prefill = "Merge branch 'side'";
    assert!(prefill_untouched("Merge branch 'side'\n", prefill));
    assert!(!prefill_untouched("Merge branch 'side' + notes", prefill));
    assert!(!prefill_untouched("", prefill));
}

#[test]
fn commit_rules_for_plain_amend_and_merge() {
    // Plain: needs something staged, or an amend.
    assert!(!can_commit(false, false, 0, 0));
    assert!(can_commit(false, false, 2, 0));
    assert!(can_commit(false, true, 0, 0));
    // A merge commits with nothing newly staged, but not amended.
    assert!(can_commit(true, false, 0, 0));
    assert!(!can_commit(true, true, 0, 0));
    // Unmerged paths block everything.
    assert!(!can_commit(true, false, 3, 1));
    assert!(!can_commit(false, false, 3, 1));
}

#[test]
fn conflict_markers_and_both_sides_are_classified() {
    use ConflictKind::*;
    let text = "top\n<<<<<<< HEAD\nours\n||||||| base\nold\n=======\ntheirs\n>>>>>>> side\nbottom\n=======\n";
    let kinds: Vec<_> = conflict_lines(text.lines())
        .into_iter()
        .map(|l| l.kind)
        .collect();
    assert_eq!(
        kinds,
        [Plain, Marker, Ours, Marker, Plain, Marker, Theirs, Marker, Plain, Plain]
    );
    assert!(conflict_lines("".lines()).is_empty());
}

#[test]
fn a_single_line_diff_is_never_narrower_than_the_pane() {
    assert!(diff_width(px(7.), 4, 400.) >= px(400.));
    assert!(split_width(400.) >= px(400.));
}

/// A changed file of `path`, for the counter tests.
fn working_file(path: &str, kind: ChangeKind, untracked: bool) -> WorkingFile {
    WorkingFile {
        kind,
        old_path: None,
        path: path.into(),
        added: 1,
        deleted: 0,
        binary: false,
        untracked,
    }
}

/// Writes `content` to `file` under `dir`, creating parent directories.
fn write(dir: &Path, file: &str, content: impl AsRef<[u8]>) {
    let path = dir.join(file);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

/// Opens the changes view as the window root and waits for its status.
fn open_changes(
    repo: &crate::test_support::TempRepo,
    cx: &mut gpui::TestAppContext,
) -> (gpui::VisualTestContext, Entity<ChangesView>) {
    use gpui::{size, AppContext};

    let git = crate::test_support::git();
    cx.update(ui::init).expect("ui::init");
    cx.update(|cx| bind_keys(cx, &crate::settings::Settings::default()));
    let (mut cx, view) =
        crate::test_support::open_test_window(cx, size(px(1400.), px(900.)), |window, cx| {
            cx.new(|cx| ChangesView::new(repo.path().to_path_buf(), Ok(git.clone()), window, cx))
        });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (cx, view)
}

/// The counters are computed when the status is stored: right after a
/// load, empty while loading and after a failed read, and not again on a
/// redraw.
#[gpui::test]
fn change_counts_follow_the_status_and_are_not_recounted(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-counts-stored");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "two\n");
    write(repo.path(), "new.txt", "new\n");

    let loaded = ChangeCounts {
        added: 1,
        modified: 1,
        deleted: 0,
    };
    let (mut cx, view) = open_changes(&repo, cx);
    view.read_with(&cx, |view, _| assert_eq!(view.change_counts(), loaded));

    let counted = count_computations();
    assert!(counted > 0, "the load counted nothing");
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(count_computations(), counted);

    view.update(&mut cx, |view, cx| view.start_status(cx));
    view.read_with(&cx, |view, _| {
        assert!(view.is_loading());
        assert_eq!(view.change_counts(), ChangeCounts::default());
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.change_counts(), loaded));

    std::fs::write(repo.path().join(".git/index"), "broken").unwrap();
    view.update(&mut cx, |view, cx| view.start_status(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(view.failure().is_some(), "the read did not fail");
        assert_eq!(view.change_counts(), ChangeCounts::default());
    });
}

/// While a reload runs the last loaded status stays readable, so counts and
/// the merge banner do not flash to zero ("all resolved").
#[gpui::test]
fn counts_survive_a_reload(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-reload");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "two\n");

    let (mut cx, view) = open_changes(&repo, cx);
    view.read_with(&cx, |view, _| assert_eq!(view.unstaged_count(), 1));
    view.update(&mut cx, |view, cx| view.start_status(cx));
    view.read_with(&cx, |view, _| {
        assert!(view.is_loading());
        assert_eq!(view.unstaged_count(), 1);
        assert_eq!(view.dirty_count(), 1);
        // Rendered lists and selection stay empty while loading.
        assert!(view.status().is_none());
    });
    cx.update(|window, _| window.refresh());
    assert!(
        cx.debug_bounds("changes-unstaged-0").is_none(),
        "the file list showed rows while loading"
    );
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert!(!view.is_loading()));

    // A failed reload keeps the last snapshot too.
    view.update(&mut cx, |view, cx| {
        view.set_status(view.generation, None, Err("boom".into()), cx)
    });
    view.read_with(&cx, |view, _| {
        assert_eq!(view.failure(), Some("boom"));
        assert_eq!(view.unstaged_count(), 1);
        assert!(view.status().is_none());
    });
    cx.update(|window, _| window.refresh());
    assert!(
        cx.debug_bounds("changes-unstaged-0").is_none(),
        "the file list showed rows after a failed read"
    );
}

/// A quiet refresh never shows the `Loading` state, and picks up a change
/// made outside the app.
#[gpui::test]
fn quiet_refresh_keeps_the_list_and_applies_changes(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-quiet");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "two\n");

    let (mut cx, view) = open_changes(&repo, cx);
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    view.read_with(&cx, |view, _| {
        assert!(!view.is_loading());
        assert!(
            view.status().is_some(),
            "the list blanked during a quiet refresh"
        );
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.unstaged_count(), 1));

    git(repo.path(), &["add", "a.txt"]);
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.staged_count(), 1);
        assert_eq!(view.unstaged_count(), 0);
    });
}

/// An outside edit that keeps a file's line counts must still reload the
/// open diff on a quiet refresh.
#[gpui::test]
fn quiet_refresh_reloads_the_diff_when_the_status_is_equal(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-quiet-diff");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "two\n");

    let (mut cx, view) = open_changes(&repo, cx);
    let added = |view: &ChangesView| {
        let data = view.diff_data().expect("the diff loaded");
        data.diff.hunks[0]
            .lines
            .iter()
            .filter(|line| line.kind == git_core::LineKind::Added)
            .map(|line| line.text.clone())
            .collect::<Vec<_>>()
    };
    view.read_with(&cx, |view, _| assert_eq!(added(view), ["two"]));

    // Still one added and one removed line: the status is equal.
    write(repo.path(), "a.txt", "three\n");
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    view.read_with(&cx, |view, _| {
        assert!(
            view.diff_data().is_some(),
            "the diff blanked during a quiet reload"
        );
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(added(view), ["three"]));
}

/// A committed `a.txt` with an unstaged edit, open in the changes view.
fn open_edited(
    name: &str,
    cx: &mut gpui::TestAppContext,
) -> (
    crate::test_support::TempRepo,
    gpui::VisualTestContext,
    Entity<ChangesView>,
) {
    let repo = crate::test_support::TempRepo::new(name);
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "two\n");
    let (cx, view) = open_changes(&repo, cx);
    (repo, cx, view)
}

#[gpui::test]
fn quiet_refreshes_during_a_read_add_one_more_read(cx: &mut gpui::TestAppContext) {
    let (repo, mut cx, view) = open_edited("changes-coalesce", cx);
    git(repo.path(), &["add", "a.txt"]);
    let before = view.read_with(&cx, |view, _| view.reads);
    view.update(&mut cx, |view, cx| {
        for _ in 0..5 {
            view.refresh_quiet(cx);
        }
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(
            view.reads - before <= 2,
            "{} status reads",
            view.reads - before
        );
        assert_eq!(view.staged_count(), 1);
        assert_eq!(view.unstaged_count(), 0);
    });
}

/// A status no read of the test repositories can produce.
fn made_up_snapshot(path: &str) -> Snapshot {
    Snapshot {
        status: WorkingStatus {
            unstaged: vec![working_file(path, ChangeKind::Modified, false)],
            ..Default::default()
        },
        merge: None,
        operation: Operation::None,
    }
}

fn unstaged_paths(view: &ChangesView) -> Vec<&str> {
    view.status()
        .expect("a loaded status")
        .unstaged
        .iter()
        .map(|file| file.path.as_str())
        .collect()
}

#[gpui::test]
fn an_answer_is_shown_when_another_read_is_wanted(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-again", cx);
    let before = view.read_with(&cx, |view, _| view.reads);
    view.update(&mut cx, |view, cx| {
        view.refresh_quiet(cx);
        view.refresh_quiet(cx);
        // The running read answers.
        let generation = view.generation;
        view.finish_read(generation, true, None, Ok(made_up_snapshot("answer")), cx);
        assert_eq!(unstaged_paths(view), ["answer"]);
        assert_eq!(view.reads - before, 2);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(unstaged_paths(view), ["a.txt"]));
}

#[gpui::test]
fn a_read_begun_before_an_action_never_replaces_its_status(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-stale", cx);
    let before = view.read_with(&cx, |view, _| view.reads);
    view.update(&mut cx, |view, cx| {
        view.refresh_quiet(cx);
        view.refresh_quiet(cx);
        let stale = view.generation;
        view.apply_status(Ok(made_up_snapshot("action")), None, cx);
        view.finish_read(stale, true, None, Ok(made_up_snapshot("stale")), cx);
        assert_eq!(unstaged_paths(view), ["action"]);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(unstaged_paths(view), ["action"]);
        assert_eq!(view.reads - before, 1, "the action's status needs no read");
    });
}

#[gpui::test]
fn a_refresh_wanted_during_a_failed_action_runs_after_it(cx: &mut gpui::TestAppContext) {
    let (repo, mut cx, view) = open_edited("changes-failed-action", cx);
    git(repo.path(), &["add", "a.txt"]);
    let before = view.read_with(&cx, |view, _| view.reads);
    view.update(&mut cx, |view, cx| {
        view.start_action(cx, |repo| {
            repo.stage(std::slice::from_ref(&"missing".to_string()))?;
            Ok(String::new())
        });
        view.refresh_quiet(cx);
        assert!(view.is_busy());
        assert_eq!(view.reads, before, "a read started during the action");
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(!view.is_busy());
        assert_eq!(view.reads - before, 1);
        assert_eq!(view.staged_count(), 1);
    });
}

/// The events the view emits from now on.
fn recorded_events(
    cx: &mut gpui::VisualTestContext,
    view: &Entity<ChangesView>,
) -> Rc<RefCell<Vec<ChangesEvent>>> {
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(view, move |_, event: &ChangesEvent, _| {
            sink.borrow_mut().push(event.clone());
        })
        .detach();
    });
    events
}

/// Fills the commit box and turns Amend on.
fn type_an_amend(cx: &mut gpui::VisualTestContext, view: &Entity<ChangesView>) {
    view.update(cx, |view, cx| {
        view.amend = true;
        view.message
            .update(cx, |input, cx| input.set_text("subject", cx));
    });
}

#[gpui::test]
fn a_commit_that_landed_is_done_when_the_status_read_fails(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-commit-unread", cx);
    let events = recorded_events(&mut cx, &view);
    type_an_amend(&mut cx, &view);
    view.update_in(&mut cx, |view, window, cx| {
        let result = Ok(("done".to_string(), Err("unreadable".to_string())));
        view.finish_commit(result, true, window, cx);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        assert_eq!(view.message.read(cx).text().to_string(), "");
        assert!(!view.amend);
        assert_eq!(view.failure(), Some("unreadable"));
    });
    assert_eq!(
        *events.borrow(),
        [ChangesEvent::Committed, ChangesEvent::PushAfterCommit]
    );
}

#[gpui::test]
fn a_failed_commit_keeps_the_message_and_amend(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-commit-failed", cx);
    let events = recorded_events(&mut cx, &view);
    type_an_amend(&mut cx, &view);
    view.update_in(&mut cx, |view, window, cx| {
        view.finish_commit(Err("rejected".to_string()), true, window, cx);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        assert_eq!(view.message.read(cx).text().to_string(), "subject");
        assert!(view.amend);
        assert_eq!(view.failure(), None);
    });
    assert!(events.borrow().is_empty());
}

#[gpui::test]
fn an_action_that_landed_is_done_when_the_status_read_fails(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-action-unread", cx);
    let events = recorded_events(&mut cx, &view);
    view.update_in(&mut cx, |view, window, cx| {
        let result = Ok(("done".to_string(), Err("unreadable".to_string())));
        view.finish_action(result, Some(ChangesEvent::MergeAborted), window, cx);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.failure(), Some("unreadable"));
    });
    assert_eq!(*events.borrow(), [ChangesEvent::MergeAborted]);
}

#[gpui::test]
fn refresh_supersedes_a_running_read(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-supersede", cx);
    let before = view.read_with(&cx, |view, _| view.reads);
    view.update(&mut cx, |view, cx| {
        view.refresh_quiet(cx);
        view.refresh_quiet(cx);
        let superseded = view.generation;
        view.refresh(cx);
        assert_eq!(view.reads - before, 2);
        // The late answer neither shows nor unmarks the newer read.
        view.finish_read(superseded, true, None, Ok(made_up_snapshot("old")), cx);
        assert!(view.is_loading());
        assert_eq!(view.in_flight, Some(view.generation));
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(unstaged_paths(view), ["a.txt"]);
        assert_eq!(view.reads - before, 2, "refresh clears the wanted read");
    });
}

#[test]
fn merge_info_comparison_ignores_a_message_that_was_not_read() {
    let info = |branch: Option<&str>, message: Option<&str>| {
        Some(MergeInfo {
            branch: branch.map(str::to_string),
            message: message.map(str::to_string),
        })
    };
    assert!(merge_unchanged(&None, &None));
    assert!(!merge_unchanged(&None, &info(Some("x"), None)));
    assert!(!merge_unchanged(&info(Some("x"), None), &None));
    // Later reads of a merge carry no message.
    assert!(merge_unchanged(
        &info(Some("x"), Some("m")),
        &info(Some("x"), None)
    ));
    assert!(!merge_unchanged(
        &info(Some("x"), Some("m")),
        &info(Some("y"), None)
    ));
    assert!(!merge_unchanged(
        &info(Some("x"), Some("m")),
        &info(Some("x"), Some("n"))
    ));
}

/// Space on a focused file row stages the selected file; Ctrl+Shift+Z asks
/// to discard it through the inline confirm bar and discards nothing.
#[gpui::test]
fn space_stages_and_ctrl_shift_z_asks_to_discard(cx: &mut gpui::TestAppContext) {
    use gpui::Modifiers;

    let repo = crate::test_support::TempRepo::new("changes-keys");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "two\n");

    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx
        .debug_bounds("changes-unstaged-0")
        .expect("the unstaged row was not drawn");
    cx.simulate_click(row.center(), Modifiers::default());
    cx.run_until_parked();

    cx.simulate_keystrokes("secondary-shift-z");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(
            view.confirming_discard,
            Some(Selection {
                side: Side::Unstaged,
                index: 0
            })
        );
        assert_eq!(view.unstaged_count(), 1, "the key discarded without asking");
    });
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "two\n"
    );

    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.staged_count(), 1, "Space did not stage the file");
        assert_eq!(view.unstaged_count(), 0);
    });
}

/// Row geometry as measured before the lists were virtualised.
#[gpui::test]
fn virtualised_rows_keep_their_geometry(cx: &mut gpui::TestAppContext) {
    let repo = conflicted_a_txt("changes-row-geometry");
    write(repo.path(), "u1.txt", "u\n");
    write(repo.path(), "u2.txt", "u\n");
    write(repo.path(), "s1.txt", "s\n");
    git(repo.path(), &["add", "s1.txt"]);
    let (mut cx, _view) = open_changes(&repo, cx);
    for (id, top) in [
        ("changes-conflicted-0", 101.),
        ("changes-unstaged-0", 162.),
        ("changes-unstaged-1", 188.),
        ("changes-staged-0", 460.),
    ] {
        let row = cx.debug_bounds(id).expect(id);
        assert_eq!(row.origin, point(px(0.), px(top)), "{id}");
        assert_eq!(row.size, size(px(299.), px(26.)), "{id}");
    }
}

/// The end of a long list stays above the next group's header. Before the
/// lists were virtualised, the last rows were cut off under it.
#[gpui::test]
fn the_last_row_of_a_long_list_can_be_scrolled_into_sight(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-list-end");
    write(repo.path(), "base.txt", "base\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    for n in 0..100 {
        write(repo.path(), &format!("u{n:03}.txt"), "u\n");
    }
    write(repo.path(), "s.txt", "s\n");
    git(repo.path(), &["add", "s.txt"]);
    let (mut cx, _view) = open_changes(&repo, cx);
    let first = cx.debug_bounds("changes-unstaged-0").expect("first row");
    cx.simulate_event(gpui::ScrollEvent {
        position: first.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-100_000.))),
        ..Default::default()
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let last = cx.debug_bounds("changes-unstaged-99").expect("last row");
    let staged = cx.debug_bounds("changes-staged-0").expect("staged row");
    // The "Staged" header, more than 30 px tall, sits between the two.
    assert!(
        last.bottom() + px(30.) <= staged.top(),
        "the last row is cut off: {last:?}, staged {staged:?}"
    );
}

/// Scrolls one group's list until row `index` is at the bottom edge.
fn scroll_group(
    cx: &mut gpui::VisualTestContext,
    view: &Entity<ChangesView>,
    side: Side,
    index: usize,
) {
    view.update(cx, |view, cx| {
        view.file_list(side)
            .scroll
            .scroll_to_item(index, ScrollStrategy::Bottom);
        cx.notify();
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

#[gpui::test]
fn only_the_visible_rows_of_every_group_are_built(cx: &mut gpui::TestAppContext) {
    let repo = conflicted_files("changes-virtual", 12);
    for n in 0..2000 {
        write(repo.path(), &format!("u{n:04}.txt"), "u\n");
    }
    for n in 0..100 {
        write(repo.path(), &format!("s{n:03}.txt"), "s\n");
    }
    git(repo.path(), &["add", "s*.txt"]);
    let (mut cx, view) = open_changes(&repo, cx);
    for (side, first, last, index) in [
        (
            Side::Conflicted,
            "changes-conflicted-0",
            "changes-conflicted-11",
            11,
        ),
        (
            Side::Unstaged,
            "changes-unstaged-0",
            "changes-unstaged-1999",
            1999,
        ),
        (Side::Staged, "changes-staged-0", "changes-staged-99", 99),
    ] {
        assert!(cx.debug_bounds(first).is_some(), "{first} not drawn");
        assert!(cx.debug_bounds(last).is_none(), "{last} was built");
        scroll_group(&mut cx, &view, side, index);
        assert!(cx.debug_bounds(last).is_some(), "{last} not scrolled to");
        assert!(cx.debug_bounds(first).is_none(), "{first} still built");
    }
}

/// Clicks the first unstaged row of 100 untracked files and scrolls it out
/// of view.
fn click_and_scroll_away(
    name: &str,
    cx: &mut gpui::TestAppContext,
) -> (
    crate::test_support::TempRepo,
    gpui::VisualTestContext,
    Entity<ChangesView>,
) {
    let repo = crate::test_support::TempRepo::new(name);
    write(repo.path(), "base.txt", "base\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    for n in 0..100 {
        write(repo.path(), &format!("u{n:03}.txt"), "u\n");
    }
    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx.debug_bounds("changes-unstaged-0").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    scroll_group(&mut cx, &view, Side::Unstaged, 99);
    assert!(cx.debug_bounds("changes-unstaged-0").is_none());
    (repo, cx, view)
}

#[gpui::test]
fn space_stages_a_selected_row_scrolled_out_of_view(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = click_and_scroll_away("changes-offscreen-space", cx);
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        let status = view.status().expect("loaded");
        assert_eq!(status.staged.len(), 1, "Space did not stage the file");
        assert_eq!(status.staged[0].path, "u000.txt");
    });
}

#[gpui::test]
fn discard_and_arrow_keys_work_for_a_row_scrolled_out_of_view(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = click_and_scroll_away("changes-offscreen-keys", cx);
    cx.simulate_keystrokes("secondary-shift-z");
    cx.run_until_parked();
    let first = Selection {
        side: Side::Unstaged,
        index: 0,
    };
    view.read_with(&cx, |view, _| {
        assert_eq!(view.confirming_discard, Some(first));
    });
    cx.simulate_keystrokes("down down");
    view.read_with(&cx, |view, _| {
        assert_eq!(view.selection, Some(Selection { index: 2, ..first }));
    });
    cx.simulate_keystrokes("up");
    view.read_with(&cx, |view, _| {
        assert_eq!(view.selection, Some(Selection { index: 1, ..first }));
    });
}

/// Only a row holds the row keys: a click beside the rows leaves them off.
#[gpui::test]
fn a_click_beside_the_rows_does_not_arm_the_row_keys(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = open_edited("changes-click-beside", cx);
    let row = cx.debug_bounds("changes-unstaged-0").expect("the row");
    cx.simulate_click(
        point(row.center().x, row.bottom() + px(40.)),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.staged_count(), 0));
}

#[gpui::test]
fn shift_f10_on_an_offscreen_conflict_scrolls_it_into_view(cx: &mut gpui::TestAppContext) {
    let repo = conflicted_files("changes-offscreen-menu", 12);
    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx.debug_bounds("changes-conflicted-0").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    scroll_group(&mut cx, &view, Side::Conflicted, 11);
    assert!(cx.debug_bounds("changes-conflicted-0").is_none());

    cx.simulate_keystrokes("shift-f10");
    for _ in 0..4 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    assert_eq!(
        cx.debug_bounds("changes-conflicted-0"),
        Some(row),
        "the row was not scrolled into view"
    );
    cx.update(|window, cx| {
        assert_eq!(ui::overlay::layer_count(window, cx), 1, "no menu opened");
    });
}

/// The list holds the focus of a row scrolled away, and is then emptied from
/// outside: its keys must not reach the file selected in another group.
#[gpui::test]
fn a_focused_list_emptied_outside_drops_the_row_keys(cx: &mut gpui::TestAppContext) {
    let (repo, mut cx, view) = click_and_scroll_away("changes-emptied-outside", cx);
    git(repo.path(), &["add", "-A"]);
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!((view.unstaged_count(), view.staged_count()), (0, 100));
    });
}

/// Staging the last row moves the selection to Staged; the list that lost
/// the row must not take the keys, or a second Space unstages the file.
#[gpui::test]
fn space_twice_on_the_last_row_stages_it_once(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-space-last-row");
    write(repo.path(), "base.txt", "base\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    write(repo.path(), "a.txt", "a\n");
    write(repo.path(), "b.txt", "b\n");
    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx.debug_bounds("changes-unstaged-1").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
    }
    view.update(&mut cx, |view, _| {
        assert_eq!((view.unstaged_count(), view.staged_count()), (1, 1));
    });
}

/// The focused last row is deleted outside the app: the selection falls back to
/// another file of the group, which Space must not stage.
#[gpui::test]
fn space_after_the_focused_row_vanished_stages_nothing(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-space-vanished");
    write(repo.path(), "base.txt", "base\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    write(repo.path(), "a.txt", "a\n");
    write(repo.path(), "b.txt", "b\n");
    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx.debug_bounds("changes-unstaged-1").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    std::fs::remove_file(repo.path().join("b.txt")).unwrap();
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    cx.run_until_parked();

    view.update(&mut cx, |view, _| {
        assert_eq!((view.unstaged_count(), view.staged_count()), (1, 0));
    });
}

/// A file that takes the place of a vanished one keeps the row's focus, so no
/// focus is lost; Space must still not stage the file selected instead, not
/// even after one more refresh.
#[gpui::test]
fn space_after_a_focused_middle_row_vanished_stages_nothing(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-space-middle");
    write(repo.path(), "base.txt", "base\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        write(repo.path(), name, "x\n");
    }
    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx.debug_bounds("changes-unstaged-1").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    std::fs::remove_file(repo.path().join("b.txt")).unwrap();
    for name in ["d.txt", "e.txt"] {
        write(repo.path(), name, "x\n");
        view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
        view.update(&mut cx, |view, _| assert_eq!(view.staged_count(), 0));
    }

    // A file the user picks again takes the key.
    let row = cx.debug_bounds("changes-unstaged-0").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    view.update(&mut cx, |view, _| assert_eq!(view.staged_count(), 1));
}

#[gpui::test]
fn space_after_a_row_out_of_view_vanished_stages_nothing(cx: &mut gpui::TestAppContext) {
    let (repo, mut cx, view) = click_and_scroll_away("changes-space-vanished-offscreen", cx);
    std::fs::remove_file(repo.path().join("u000.txt")).unwrap();
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    cx.run_until_parked();
    view.update(&mut cx, |view, _| assert_eq!(view.staged_count(), 0));
}

#[gpui::test]
fn space_twice_on_the_only_file_stages_it_once(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-space-only-file");
    write(repo.path(), "base.txt", "base\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "base"]);
    write(repo.path(), "only.txt", "o\n");
    let (mut cx, view) = open_changes(&repo, cx);
    let row = cx.debug_bounds("changes-unstaged-0").expect("the row");
    cx.simulate_click(row.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    for _ in 0..2 {
        cx.simulate_keystrokes("space");
        cx.run_until_parked();
    }
    view.update(&mut cx, |view, _| {
        assert_eq!((view.unstaged_count(), view.staged_count()), (0, 1));
    });
}

#[gpui::test]
fn a_reload_puts_a_scrolled_list_back_at_the_top(cx: &mut gpui::TestAppContext) {
    let (_repo, mut cx, view) = click_and_scroll_away("changes-reload-scroll", cx);
    let status = view.update(&mut cx, |view, cx| {
        let status = view.last_arc().expect("a loaded status");
        view.set_state(StatusState::Loading(Some(status.clone())));
        cx.notify();
        status
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| {
        view.set_state(StatusState::Loaded(status));
        cx.notify();
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("changes-unstaged-0").is_some());
}

/// A merge that stops with `count` conflicted files.
fn conflicted_files(name: &str, count: usize) -> crate::test_support::TempRepo {
    let repo = crate::test_support::TempRepo::new(name);
    let dir = repo.path();
    git(dir, &["config", "core.autocrlf", "false"]);
    let write_all = |content: &str| {
        for n in 0..count {
            write(dir, &format!("c{n:02}.txt"), content);
        }
    };
    write_all("base\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write_all("one\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write_all("two\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));
    repo
}

#[gpui::test]
fn loads_the_status_selects_the_first_file_and_stages(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-stage");
    write(repo.path(), "a.txt", "one\ntwo\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(repo.path(), "a.txt", "one\nTWO\nthree\n");
    write(repo.path(), "new.txt", "new\n");

    let (mut cx, view) = open_changes(&repo, cx);
    view.read_with(&cx, |view, _| {
        assert_eq!(view.unstaged_count(), 2, "{:?}", view.state);
        assert_eq!(view.staged_count(), 0);
        assert_eq!(
            view.selection.map(|selection| selection.side),
            Some(Side::Unstaged)
        );
        let DiffState::Loaded(diff) = &view.diff else {
            panic!("the first file's diff did not load");
        };
        assert!(diff.rows.iter().any(|row| row.text == "TWO"));
    });
    assert!(
        cx.debug_bounds("changes-view").is_some(),
        "the view was not drawn"
    );
    assert!(
        cx.debug_bounds("changes-unstaged-0").is_some(),
        "the first unstaged row was not drawn"
    );
    assert!(
        cx.debug_bounds("changes-unstaged-1").is_some(),
        "the untracked row was not drawn"
    );

    view.update(&mut cx, |view, cx| view.stage_file(Side::Unstaged, 0, cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        let status = view.status().expect("the status reloaded");
        assert_eq!(status.staged.len(), 1);
        assert_eq!(status.staged[0].path, "a.txt");
        assert_eq!(status.unstaged.len(), 1);
        assert_eq!(status.unstaged[0].path, "new.txt");
    });

    view.update(&mut cx, |view, cx| view.stage_all(Side::Unstaged, cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.staged_count(), 2);
        assert_eq!(view.unstaged_count(), 0);
    });

    view.update(&mut cx, |view, cx| view.stage_all(Side::Staged, cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.staged_count(), 0);
        assert_eq!(view.unstaged_count(), 2);
    });
}

/// A stopped merge: each conflicted path is listed once in its own group,
/// the merge message fills the commit box, resolving every path lets the
/// merge commit through, and the banner is gone afterwards.
#[gpui::test]
fn a_stopped_merge_lists_conflicts_once_and_commits_after_resolving(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-merge");
    let dir = repo.path();
    write(dir, "a.txt", "base\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write(dir, "a.txt", "main\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", "side\n");
    write(dir, "new.txt", "new\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));

    let (mut cx, view) = open_changes(&repo, cx);
    view.read_with(&cx, |view, cx| {
        let status = view.status().expect("loaded");
        let conflicted: Vec<_> = status.conflicted.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(conflicted, ["a.txt"]);
        assert!(status.unstaged.is_empty(), "{:?}", status.unstaged);
        let staged: Vec<_> = status.staged.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(staged, ["new.txt"]);
        assert_eq!(
            view.selection,
            Some(Selection {
                side: Side::Conflicted,
                index: 0
            })
        );
        assert_eq!(
            view.merge.as_ref().and_then(|m| m.branch.as_deref()),
            Some("side")
        );
        assert!(view
            .message
            .read(cx)
            .text()
            .starts_with("Merge branch 'side'"));
        let DiffState::Conflict(file) = &view.diff else {
            panic!("the conflicted file did not load: {:?}", view.diff);
        };
        assert!(file
            .lines
            .iter()
            .any(|line| line.kind == ConflictKind::Marker));
    });
    assert!(cx.debug_bounds("merge-banner").is_some(), "no banner");
    assert!(cx.debug_bounds("changes-conflicted-0").is_some());

    // A menu opened on a row that is gone by click time must not act on
    // whatever now sits at that index: a stale path does nothing.
    view.update(&mut cx, |view, cx| {
        view.resolve_conflict("gone.txt".into(), Resolve::MarkResolved, cx)
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.conflicted_count(), 1);
        assert_eq!(view.staged_count(), 1, "the stale path staged something");
    });

    // Space must not mark a conflicted path resolved.
    view.update(&mut cx, |view, cx| view.stage_selected(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.conflicted_count(), 1));

    view.update(&mut cx, |view, cx| {
        view.resolve_conflict("a.txt".into(), Resolve::Take(ConflictSide::Theirs), cx)
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert_eq!(view.conflicted_count(), 0);
        assert!(view.merge.is_some());
        assert!(can_commit(true, false, view.staged_count(), 0));
    });
    view.update_in(&mut cx, |view, window, cx| view.commit(window, cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(view.merge.is_none());
        assert_eq!(view.staged_count(), 0);
    });
    assert!(cx.debug_bounds("merge-banner").is_none());
    let repo = Repo::open(crate::test_support::git(), dir).unwrap();
    assert_eq!(repo.operation().unwrap(), Operation::None);
}

/// While the conflict editor covers the lists, the hidden lists do not
/// react: a status refresh loads no diff, the arrow-key selection does not
/// move; closing the editor catches the diff pane up with the selection.
#[gpui::test]
fn the_hidden_lists_stay_still_while_the_conflict_editor_is_open(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-editor-hidden");
    let dir = repo.path();
    write(dir, "a.txt", "1\n2\n3\n");
    write(dir, "z.txt", "z\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write(dir, "a.txt", "1\nmain\n3\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", "1\nside\n3\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));
    // An unstaged change gives the lists a second row to move to.
    write(dir, "z.txt", "z2\n");

    let (mut cx, view) = open_changes(&repo, cx);
    view.update_in(&mut cx, |view, window, cx| {
        view.open_conflict_editor("a.txt".into(), window, cx)
    });
    cx.run_until_parked();
    let (selection, generation) =
        view.read_with(&cx, |view, _| (view.selection, view.diff_generation));
    assert_eq!(selection.map(|s| s.side), Some(Side::Conflicted));

    view.update(&mut cx, |view, cx| view.refresh(cx));
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| view.step_selection(1, cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(view.editor.is_some());
        assert_eq!(view.diff_generation, generation, "no diff while hidden");
        assert_eq!(view.selection, selection, "the selection did not move");
    });

    // Closing the editor loads the diff of the (unchanged) selection.
    let editor = view.read_with(&cx, |view, _| view.editor.as_ref().unwrap().0.clone());
    editor.update(&mut cx, |editor, cx| editor.cancel(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(view.editor.is_none());
        assert_eq!(view.selection, selection);
        assert_ne!(view.diff_generation, generation, "the diff pane caught up");
    });
}

/// A merge of `a.txt` (`one` on main, `two` on side) that stops with a conflict.
fn conflicted_a_txt(name: &str) -> crate::test_support::TempRepo {
    let repo = crate::test_support::TempRepo::new(name);
    let dir = repo.path();
    git(dir, &["config", "core.autocrlf", "false"]);
    write(dir, "a.txt", "1\nbase\n3\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write(dir, "a.txt", "1\none\n3\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", "1\ntwo\n3\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));
    repo
}

/// Selections that arrive faster than the reads start leave only the last
/// read to run, for plain and conflicted files alike, and clearing the
/// selection leaves none.
#[gpui::test]
fn superseded_file_reads_are_dropped(cx: &mut gpui::TestAppContext) {
    use std::sync::atomic::Ordering;

    let repo = crate::test_support::TempRepo::new("changes-superseded");
    let dir = repo.path();
    git(dir, &["config", "core.autocrlf", "false"]);
    let conflicted = ["a.txt", "b.txt", "c.txt"];
    let write_all = |content: &str| {
        for file in conflicted {
            write(dir, file, content);
        }
    };
    write_all("base\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write_all("one\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write_all("two\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));
    for index in 0..17 {
        write(
            dir,
            &format!("u{index:02}.txt"),
            format!("body {index:02}\n"),
        );
    }

    let (mut cx, view) = open_changes(&repo, cx);
    let reads = view.read_with(&cx, |view, _| view.diff_reads.clone());
    let conflicts = |index| (Side::Conflicted, index);
    let unstaged = |index| (Side::Unstaged, index);

    // 20 selections ending on a plain file, then 20 ending on a conflict.
    let plain_last: Vec<_> = [1, 2, 0]
        .map(conflicts)
        .into_iter()
        .chain((0..17).map(unstaged))
        .collect();
    let conflict_last: Vec<_> = (0..17)
        .map(unstaged)
        .chain([0, 2, 1].map(conflicts))
        .collect();
    for (files, is_conflict) in [(plain_last, false), (conflict_last, true)] {
        let before = reads.load(Ordering::SeqCst);
        for (side, index) in files {
            view.update(&mut cx, |view, cx| view.select(side, index, cx));
        }
        cx.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), before + 1);
        view.read_with(&cx, |view, _| match &view.diff {
            DiffState::Conflict(file) if is_conflict => {
                assert!(file.lines.iter().any(|line| line.text.contains("two")));
            }
            DiffState::Loaded(diff) if !is_conflict => {
                assert!(diff.rows.iter().any(|row| row.text.contains("body 16")));
            }
            other => panic!("the last file did not load: {other:?}"),
        });
    }

    let before = reads.load(Ordering::SeqCst);
    view.update(&mut cx, |view, cx| {
        view.select(Side::Unstaged, 3, cx);
        view.selection = None;
        view.start_diff(cx);
    });
    cx.run_until_parked();
    assert_eq!(reads.load(Ordering::SeqCst), before);
    view.read_with(&cx, |view, _| {
        assert!(matches!(view.diff, DiffState::Empty))
    });
}

/// Work done outside the editor is not overwritten silently: a file that
/// changed after the merge warns at load and asks before saving; one that
/// changed while the editor was open is not written and is reloaded; one
/// whose merge was aborted is not written either.
#[gpui::test]
fn the_conflict_editor_protects_work_done_elsewhere(cx: &mut gpui::TestAppContext) {
    let repo = conflicted_a_txt("changes-editor-outside");
    let dir = repo.path();
    let ours = git_core::ConflictResolution::Picked(vec![ConflictSide::Ours]);

    // rerere / an IDE changed the file after the merge, before the editor.
    write(dir, "a.txt", "1\nresolved by rerere\n3\n");
    let (mut cx, view) = open_changes(&repo, cx);
    view.update_in(&mut cx, |view, window, cx| {
        view.open_conflict_editor("a.txt".into(), window, cx)
    });
    cx.run_until_parked();
    let editor = view.read_with(&cx, |view, _| view.editor.as_ref().unwrap().0.clone());
    editor.read_with(&cx, |editor, _| assert!(editor.changed_after_merge()));
    cx.simulate_keystrokes("alt-1");
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.resolution(0), Some(&ours))
    });
    // Save asks first and writes nothing yet.
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    editor.read_with(&cx, |editor, _| assert!(editor.confirming()));
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "1\nresolved by rerere\n3\n"
    );
    editor.update(&mut cx, |editor, cx| editor.accept_confirm(cx));
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "1\none\n3\n"
    );
    view.read_with(&cx, |view, _| assert!(view.editor.is_none()));
}

#[gpui::test]
fn a_file_changed_while_the_editor_is_open_is_not_overwritten(cx: &mut gpui::TestAppContext) {
    let repo = conflicted_a_txt("changes-editor-changed-open");
    let dir = repo.path();
    let (mut cx, view) = open_changes(&repo, cx);
    view.update_in(&mut cx, |view, window, cx| {
        view.open_conflict_editor("a.txt".into(), window, cx)
    });
    cx.run_until_parked();
    let editor = view.read_with(&cx, |view, _| view.editor.as_ref().unwrap().0.clone());
    editor.read_with(&cx, |editor, _| assert!(!editor.changed_after_merge()));
    cx.simulate_keystrokes("alt-1");
    write(dir, "a.txt", "1\nedited meanwhile\n3\n");
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    // Nothing was written; the editor is open again on the file as it is.
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "1\nedited meanwhile\n3\n"
    );
    view.read_with(&cx, |view, _| {
        assert!(view.editor.is_some());
        assert_eq!(view.conflicted_count(), 1);
    });
    editor.read_with(&cx, |editor, _| {
        assert!(editor.changed_after_merge(), "reloaded: now it warns");
        assert!(!editor.can_save(), "the picks were dropped by the reload");
    });
}

#[gpui::test]
fn saving_after_the_merge_was_aborted_writes_nothing(cx: &mut gpui::TestAppContext) {
    let repo = conflicted_a_txt("changes-editor-aborted");
    let dir = repo.path();
    let (mut cx, view) = open_changes(&repo, cx);
    view.update_in(&mut cx, |view, window, cx| {
        view.open_conflict_editor("a.txt".into(), window, cx)
    });
    cx.run_until_parked();
    let editor = view.read_with(&cx, |view, _| view.editor.as_ref().unwrap().0.clone());
    cx.simulate_keystrokes("alt-2");
    git(dir, &["merge", "--abort"]);
    let after_abort = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        after_abort
    );
    // No merge left: the status read closes the editor.
    view.read_with(&cx, |view, _| assert!(view.editor.is_none()));
    drop(editor);
}

/// The conflict editor end to end on a real merge: two conflicts in
/// `a.txt`, one in `b.txt`. Picks rebuild the file, save writes and stages
/// it and moves to the next conflicted file, Esc with picks asks first, and
/// resolving the last file hands the view back.
#[gpui::test]
fn the_conflict_editor_resolves_files_in_turn(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-editor");
    let dir = repo.path();
    let base = "a1\none\na2\na3\na4\na5\na6\ntwo\na7\n";
    write(dir, "a.txt", base);
    write(dir, "b.txt", "x\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    let edit = |one: &str, two: &str| base.replace("one", one).replace("two", two);
    write(dir, "a.txt", edit("one-main", "two-main"));
    write(dir, "b.txt", "x-main\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", edit("one-side", "two-side"));
    write(dir, "b.txt", "x-side\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));

    let (mut cx, view) = open_changes(&repo, cx);
    view.update_in(&mut cx, |view, window, cx| {
        view.open_conflict_editor("a.txt".into(), window, cx)
    });
    cx.run_until_parked();
    let editor = view.read_with(&cx, |view, _| {
        view.editor.as_ref().expect("the editor opened").0.clone()
    });
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.path(), "a.txt");
        assert_eq!(editor.counts(), Some((2, 2)));
        assert!(!editor.can_save(), "save must wait for every conflict");
    });

    // Save is a no-op while a conflict is open.
    editor.update(&mut cx, |editor, cx| editor.save(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.conflicted_count(), 2));

    // Alt+1 toggles ours on the focused (first) conflict.
    cx.simulate_keystrokes("alt-1");
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.focused(), Some(0));
        assert_eq!(
            editor.resolution(0),
            Some(&git_core::ConflictResolution::Picked(vec![
                ConflictSide::Ours
            ]))
        );
    });
    // Second conflict: theirs ticked first, then ours.
    editor.update(&mut cx, |editor, cx| {
        editor.toggle_pick(1, ConflictSide::Theirs, cx);
        editor.toggle_pick(1, ConflictSide::Ours, cx);
    });
    editor.read_with(&cx, |editor, _| assert!(editor.can_save()));
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();

    let saved = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert_eq!(
        saved,
        "a1\none-main\na2\na3\na4\na5\na6\ntwo-side\ntwo-main\na7\n"
    );
    view.read_with(&cx, |view, _| {
        let status = view.status().expect("loaded");
        let conflicted: Vec<_> = status.conflicted.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(conflicted, ["b.txt"]);
        assert!(status.staged.iter().any(|f| f.path == "a.txt"));
    });
    // The editor moved on to the next conflicted file by itself.
    let editor = view.read_with(&cx, |view, _| {
        view.editor.as_ref().expect("still open").0.clone()
    });
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.path(), "b.txt");
        assert_eq!(editor.counts(), Some((1, 1)));
    });

    // Esc without picks would leave at once; with a pick it asks first.
    editor.update(&mut cx, |editor, cx| {
        editor.toggle_pick(0, ConflictSide::Theirs, cx)
    });
    cx.simulate_keystrokes("escape");
    editor.read_with(&cx, |editor, _| assert!(editor.confirming()));
    view.read_with(&cx, |view, _| assert!(view.editor.is_some()));
    // A second Esc is "Keep editing".
    cx.simulate_keystrokes("escape");
    editor.read_with(&cx, |editor, _| assert!(!editor.confirming()));

    editor.update(&mut cx, |editor, cx| editor.save(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        assert!(view.editor.is_none(), "the last file closes the editor");
        assert_eq!(view.conflicted_count(), 0);
    });
    assert_eq!(
        std::fs::read_to_string(dir.join("b.txt")).unwrap(),
        "x-side\n"
    );
}

/// Hand-editing the result: F2 opens the text area (untouched, the region
/// stays a pick), typing makes it a hand edit that locks the picks, Esc
/// stops editing without leaving the editor, Reset restores the picks,
/// take-all asks before replacing an edit, and save writes the edit with
/// the file's own line endings.
#[gpui::test]
fn the_conflict_editor_edits_the_result_by_hand(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-editor-custom");
    let dir = repo.path();
    git(dir, &["config", "core.autocrlf", "false"]);
    let file = |middle: &str| format!("a\r\n{middle}\r\nb\r\n");
    write(dir, "a.txt", file("one"));
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write(dir, "a.txt", file("one-main"));
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", file("one-side"));
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    let outcome = Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();
    assert!(matches!(outcome, git_core::MergeOutcome::Stopped { .. }));

    let (mut cx, view) = open_changes(&repo, cx);
    view.update_in(&mut cx, |view, window, cx| {
        view.open_conflict_editor("a.txt".into(), window, cx)
    });
    cx.run_until_parked();
    let editor = view.read_with(&cx, |view, _| {
        view.editor.as_ref().expect("the editor opened").0.clone()
    });
    let ours = git_core::ConflictResolution::Picked(vec![ConflictSide::Ours]);
    let custom = |text: &str| git_core::ConflictResolution::Custom(text.to_owned());

    // Alt+1, then F2: the text area opens on the picked lines; opening it
    // does not make the region a hand edit.
    cx.simulate_keystrokes("alt-1");
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    editor.read_with(&cx, |editor, cx| {
        assert_eq!(editor.editing(), Some(0));
        assert_eq!(editor.resolution(0), Some(&ours));
        assert_eq!(editor.edit_area().unwrap().read(cx).text(), "one-main");
    });

    // The editor's Alt keys are not for the text area: pressing one while
    // typing neither toggles a pick nor leaves the text area.
    cx.simulate_keystrokes("alt-2 alt-down alt-up");
    cx.run_until_parked();
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.editing(), Some(0));
        assert_eq!(editor.resolution(0), Some(&ours));
    });

    // Typing makes the region a hand edit: resolved, picks locked.
    let area = editor.read_with(&cx, |editor, _| editor.edit_area().unwrap());
    area.update(&mut cx, |area, cx| area.set_text("first\nsecond", cx));
    cx.run_until_parked();
    editor.update(&mut cx, |editor, cx| {
        editor.toggle_pick(0, ConflictSide::Theirs, cx)
    });
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.resolution(0), Some(&custom("first\nsecond")));
        assert!(editor.can_save());
    });

    // Esc in the text area only stops editing: the editor stays open and
    // nothing asks for a confirmation.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.editing(), None);
        assert!(!editor.confirming());
        assert_eq!(editor.resolution(0), Some(&custom("first\nsecond")));
    });
    view.read_with(&cx, |view, _| assert!(view.editor.is_some()));

    // Reset to picks brings the tick back.
    editor.update(&mut cx, |editor, cx| editor.reset_picks(0, cx));
    editor.read_with(&cx, |editor, _| {
        assert_eq!(editor.resolution(0), Some(&ours));
    });

    // Edit again; "take theirs for all" must ask before replacing it.
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    let area = editor.read_with(&cx, |editor, _| editor.edit_area().unwrap());
    area.update(&mut cx, |area, cx| area.set_text("hand edit", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    editor.update(&mut cx, |editor, cx| {
        editor.request_take_all(ConflictSide::Theirs, cx)
    });
    editor.read_with(&cx, |editor, _| {
        assert!(editor.confirming());
        assert_eq!(editor.resolution(0), Some(&custom("hand edit")));
    });
    // Esc is "Keep editing".
    cx.simulate_keystrokes("escape");
    editor.read_with(&cx, |editor, _| {
        assert!(!editor.confirming());
        assert_eq!(editor.resolution(0), Some(&custom("hand edit")));
    });

    // Ctrl+S saves the edit with the file's CRLF endings.
    cx.simulate_keystrokes("secondary-s");
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(dir.join("a.txt")).unwrap(),
        "a\r\nhand edit\r\nb\r\n"
    );
    view.read_with(&cx, |view, _| {
        assert!(view.editor.is_none(), "the last file closes the editor");
        assert_eq!(view.conflicted_count(), 0);
    });
}

/// A conflicted squash has no `MERGE_HEAD`: it still gets the banner, the
/// squash message prefill and an abort that works.
#[gpui::test]
fn a_conflicted_squash_shows_the_banner_and_aborts(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-squash");
    let dir = repo.path();
    write(dir, "a.txt", "base\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write(dir, "a.txt", "main\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", "side\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::Squash)
        .unwrap();

    let (mut cx, view) = open_changes(&repo, cx);
    view.read_with(&cx, |view, cx| {
        assert_eq!(view.operation(), Operation::Squash);
        assert!(view.merge.is_some() && view.squashing());
        assert!(view
            .message
            .read(cx)
            .text()
            .starts_with("Squashed commit of the following"));
        // A squash commits like a plain commit, not like a merge.
        assert!(!view.merging());
    });
    assert!(cx.debug_bounds("merge-banner").is_some(), "no banner");
    view.update(&mut cx, |view, cx| view.abort_merge(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        assert!(view.merge.is_none());
        assert_eq!(view.operation(), Operation::None);
        assert_eq!(view.message.read(cx).text(), "");
    });
    assert!(!dir.join(".git/SQUASH_MSG").exists());
}

/// Aborting a merge removes the untouched prefilled message again.
#[gpui::test]
fn aborting_a_merge_clears_the_prefilled_message(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-abort");
    let dir = repo.path();
    write(dir, "a.txt", "base\n");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["branch", "side"]);
    write(dir, "a.txt", "main\n");
    git(dir, &["commit", "-q", "-am", "main"]);
    git(dir, &["switch", "-q", "side"]);
    write(dir, "a.txt", "side\n");
    git(dir, &["commit", "-q", "-am", "side"]);
    git(dir, &["switch", "-q", "main"]);
    Repo::open(crate::test_support::git(), dir)
        .unwrap()
        .merge("side", git_core::MergeType::FastForwardIfPossible)
        .unwrap();

    let (mut cx, view) = open_changes(&repo, cx);
    view.read_with(&cx, |view, cx| {
        assert!(view.message.read(cx).text().starts_with("Merge branch"));
    });
    view.update(&mut cx, |view, cx| view.abort_merge(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, cx| {
        assert!(view.merge.is_none());
        assert_eq!(view.message.read(cx).text().to_string(), "");
    });
}

/// Picking a line in the diff stages only that line of the hunk.
#[gpui::test]
fn stages_a_picked_line(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-lines");
    let mut original = String::new();
    for line in 1..=20 {
        original.push_str(&format!("line {line}\n"));
    }
    write(repo.path(), "a.txt", &original);
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    let changed = original
        .replace("line 2\n", "line two\n")
        .replace("line 18\n", "line eighteen\n");
    write(repo.path(), "a.txt", &changed);

    let (mut cx, view) = open_changes(&repo, cx);
    let target = view.read_with(&cx, |view, _| {
        let data = view.diff_data().expect("the diff loaded");
        let row = data
            .rows
            .iter()
            .find(|row| row.text == "line eighteen")
            .expect("the second hunk's added line");
        (row.hunk.unwrap(), row.line.unwrap())
    });
    let picked_count = view.update(&mut cx, |view, cx| {
        view.toggle_pick(target.0, target.1, false, cx);
        assert_eq!(view.picked.len(), 1);
        assert_eq!(view.picked_in(target.0), 1);
        view.picks(target.0)
    });
    assert_eq!(picked_count.len(), 1);
    assert!(picked_count[0].lines.is_some());
    view.update(&mut cx, |view, cx| view.stage_hunk(target.0, cx));
    cx.run_until_parked();

    view.read_with(&cx, |view, _| {
        let status = view.status().expect("the status reloaded");
        assert_eq!(status.staged.len(), 1);
        assert_eq!(status.unstaged.len(), 1);
    });
    let cached = repo.run_git(&["diff", "--cached", "-U0"]);
    assert!(cached.contains("+line eighteen"), "{cached}");
    assert!(!cached.contains("+line two"), "{cached}");
}

/// A quiet refresh keeps picked lines only while the diff is the same: in
/// another diff the same positions are other lines.
#[gpui::test]
fn a_changed_diff_drops_the_picked_lines(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-stale-picks");
    let mut original = String::new();
    for line in 1..=20 {
        original.push_str(&format!("line {line}\n"));
    }
    write(repo.path(), "a.txt", &original);
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);
    write(
        repo.path(),
        "a.txt",
        original.replace("line 2\n", "line two\n"),
    );

    let (mut cx, view) = open_changes(&repo, cx);
    view.update(&mut cx, |view, cx| {
        let data = view.diff_data().expect("the diff loaded");
        let row = data
            .rows
            .iter()
            .find(|row| row.text == "line two")
            .expect("the added line");
        view.toggle_pick(row.hunk.unwrap(), row.line.unwrap(), false, cx);
        view.refresh_quiet(cx);
    });
    cx.run_until_parked();
    view.read_with(&cx, |view, _| assert_eq!(view.picked.len(), 1));

    // As many added and deleted lines as before: the status compares equal.
    write(
        repo.path(),
        "a.txt",
        original.replace("line 10\n", "line ten\n"),
    );
    view.update(&mut cx, |view, cx| view.refresh_quiet(cx));
    cx.run_until_parked();
    view.read_with(&cx, |view, _| {
        let data = view.diff_data().expect("the diff reloaded");
        assert!(data.rows.iter().any(|row| row.text == "line ten"));
        assert!(view.picked.is_empty());
        assert_eq!(view.pick_anchor, None);
    });
}

/// Ctrl+Enter in the message editor reaches the view root and commits.
#[gpui::test]
fn ctrl_enter_commits_from_the_message_editor(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-ctrl-enter");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);

    let (mut cx, view) = open_changes(&repo, cx);
    write(repo.path(), "a.txt", "two\n");
    view.update(&mut cx, |view, cx| view.refresh(cx));
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| view.stage_all(Side::Unstaged, cx));
    cx.run_until_parked();

    let handle = cx.update(|window, cx| {
        let handle = view.read(cx).message.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        handle
    });
    let _ = handle;
    cx.simulate_input("first commit");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();

    view.read_with(&cx, |view, cx| {
        let status = view.status().expect("the status reloaded");
        assert_eq!(status.head.as_ref().unwrap().summary, "first commit");
        assert_eq!(status.unstaged_count(), 0);
        assert_eq!(view.message.read(cx).text(), "");
    });
}

#[gpui::test]
fn commits_the_index_and_prefills_the_amend_message(cx: &mut gpui::TestAppContext) {
    let repo = crate::test_support::TempRepo::new("changes-commit");
    write(repo.path(), "a.txt", "one\n");
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "one"]);

    let (mut cx, view) = open_changes(&repo, cx);
    write(repo.path(), "a.txt", "two\n");
    view.update(&mut cx, |view, cx| view.refresh(cx));
    cx.run_until_parked();
    view.update(&mut cx, |view, cx| {
        view.message.update(cx, |message, cx| {
            message.set_text("feat: two\n\nWhy it exists.\n", cx)
        });
        view.stage_all(Side::Unstaged, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.commit(window, cx));
    });
    cx.run_until_parked();

    view.read_with(&cx, |view, cx| {
        let status = view.status().expect("the status reloaded");
        assert_eq!(status.staged_count(), 0);
        assert_eq!(status.unstaged_count(), 0);
        assert_eq!(status.head.as_ref().unwrap().summary, "feat: two");
        assert_eq!(view.message.read(cx).text(), "");
    });
    // The amend hint uses HEAD's full message.
    view.update(&mut cx, |view, cx| view.set_amend(true, cx));
    view.read_with(&cx, |view, cx| {
        assert_eq!(view.message.read(cx).text(), "feat: two\n\nWhy it exists.");
    });
}
