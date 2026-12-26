use git_core::ConflictGuard;

use super::*;

/// A conflict model over plain strings: `ours` / `theirs` / `base` lines
/// and hand-written segments.
fn model(
    base: &[&str],
    ours: &[&str],
    theirs: &[&str],
    segments: Vec<ConflictSegment>,
) -> TextConflict {
    let owned = |lines: &[&str]| lines.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    TextConflict {
        base: Some(owned(base)),
        ours: owned(ours),
        theirs: owned(theirs),
        base_endings: vec![git_core::LineEnding::Lf; base.len()],
        ours_endings: vec![git_core::LineEnding::Lf; ours.len()],
        theirs_endings: vec![git_core::LineEnding::Lf; theirs.len()],
        segments,
        guard: ConflictGuard::default(),
    }
}

/// Stable `a`, conflict (ours x1 x2 / theirs y1 / base b1 b2 b3), auto
/// theirs `c`→`C`, same `s`, conflict (ours-only line / nothing).
fn sample() -> TextConflict {
    model(
        &["a", "b1", "b2", "b3", "c", "s", "m"],
        &["a", "x1", "x2", "c", "s", "o"],
        &["a", "y1", "C", "s"],
        vec![
            ConflictSegment::Stable {
                base: 0..1,
                ours: 0..1,
                theirs: 0..1,
            },
            ConflictSegment::Conflict {
                base: 1..4,
                ours: 1..3,
                theirs: 1..2,
            },
            ConflictSegment::Auto {
                side: ConflictSide::Theirs,
                base: 4..5,
                ours: 3..4,
                theirs: 2..3,
            },
            ConflictSegment::Same {
                base: 5..6,
                ours: 4..5,
                theirs: 3..4,
            },
            ConflictSegment::Conflict {
                base: 6..7,
                ours: 5..6,
                theirs: 4..4,
            },
        ],
    )
}

fn kinds(rows: &[Row]) -> Vec<RowKind> {
    rows.iter().map(|r| r.kind).collect()
}

#[test]
fn rows_align_the_two_sides_with_fillers() {
    let conflict = sample();
    let rows = rows(&conflict, false);
    assert_eq!(
        kinds(&rows),
        [
            RowKind::Stable,
            RowKind::ConflictHead { index: 0 },
            RowKind::Conflict {
                index: 0,
                last: false
            },
            RowKind::Conflict {
                index: 0,
                last: true
            },
            RowKind::Auto(ConflictSide::Theirs),
            RowKind::Same,
            RowKind::ConflictHead { index: 1 },
            RowKind::Conflict {
                index: 1,
                last: true
            },
        ]
    );
    // Conflict 0: two lines of ours against one of theirs plus a filler.
    assert_eq!(
        rows[2].cells,
        Cells {
            ours: Some(1),
            base: None,
            theirs: Some(1)
        }
    );
    assert_eq!(
        rows[3].cells,
        Cells {
            ours: Some(2),
            base: None,
            theirs: None
        }
    );
    // The header row has no lines; line numbers are side indexes.
    assert_eq!(rows[1].cells, Cells::default());
    // Conflict 1: theirs deleted the line, so its cell is a filler.
    assert_eq!(rows[7].cells.ours, Some(5));
    assert_eq!(rows[7].cells.theirs, None);
    assert_eq!(head_rows(&rows), [1, 6]);
}

#[test]
fn the_base_pane_pads_the_conflict_to_its_own_length() {
    let conflict = sample();
    let rows = rows(&conflict, true);
    // Conflict 0 has three base lines now: three body rows.
    let body: Vec<_> = rows
        .iter()
        .filter(|r| matches!(r.kind, RowKind::Conflict { index: 0, .. }))
        .collect();
    assert_eq!(body.len(), 3);
    assert_eq!(body[2].cells.base, Some(3));
    assert_eq!(body[2].cells.ours, None);
    assert_eq!(
        body[2].kind,
        RowKind::Conflict {
            index: 0,
            last: true
        }
    );
    // Stable rows carry the base line too.
    assert_eq!(rows[0].cells.base, Some(0));
    assert_eq!(head_rows(&rows).len(), 2);
}

#[test]
fn a_conflict_without_lines_still_gets_a_body_row() {
    let conflict = model(
        &[],
        &[],
        &[],
        vec![ConflictSegment::Conflict {
            base: 0..0,
            ours: 0..0,
            theirs: 0..0,
        }],
    );
    let rows = rows(&conflict, false);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[1].kind,
        RowKind::Conflict {
            index: 0,
            last: true
        }
    );
}

fn texts(conflict: &TextConflict, lines: &[ResultLine]) -> Vec<String> {
    lines
        .iter()
        .filter_map(|line| line.text(conflict).map(str::to_owned))
        .collect()
}

#[test]
fn the_result_marks_unresolved_regions_and_numbers_the_lines() {
    let conflict = sample();
    let lines = result_lines(&conflict, &conflict.unresolved());
    assert_eq!(
        lines
            .iter()
            .map(|l| match l {
                ResultLine::Text { no, .. } => format!("t{no}"),
                ResultLine::AutoLabel { .. } => "auto".into(),
                ResultLine::Head { index } => format!("h{index}"),
                ResultLine::Placeholder { index } => format!("p{index}"),
                ResultLine::Empty { index } => format!("e{index}"),
                ResultLine::EditRow { index, .. } => format!("w{index}"),
            })
            .collect::<Vec<_>>(),
        ["t1", "h0", "p0", "auto", "t2", "t3", "h1", "p1"]
    );
    assert_eq!(result_heads(&lines), [1, 6]);
    assert_eq!(texts(&conflict, &lines), ["a", "C", "s"]);
}

#[test]
fn the_result_follows_each_kind_of_resolution() {
    let conflict = sample();
    let resolutions = vec![
        ConflictResolution::Picked(vec![ConflictSide::Theirs, ConflictSide::Ours]),
        ConflictResolution::Custom("one\r\ntwo\n".into()),
    ];
    let lines = result_lines(&conflict, &resolutions);
    assert_eq!(
        texts(&conflict, &lines),
        ["a", "y1", "x1", "x2", "C", "s", "one", "two"]
    );
    // The last line of each region closes its box; numbering continues.
    let closing: Vec<_> = lines
        .iter()
        .filter_map(|l| match l {
            ResultLine::Text {
                no,
                last: true,
                region,
                ..
            } => Some((*no, *region)),
            _ => None,
        })
        .collect();
    assert_eq!(closing, [(4, Some(0)), (8, Some(1))]);
    // A removed region (empty pick of an empty side) shows a note row.
    let removed = result_lines(
        &conflict,
        &[
            ConflictResolution::Picked(vec![ConflictSide::Ours]),
            ConflictResolution::Picked(vec![ConflictSide::Theirs]),
        ],
    );
    assert!(matches!(
        removed.last(),
        Some(ResultLine::Empty { index: 1 })
    ));
}

/// The result pane must show exactly what `render` writes.
#[test]
fn the_result_lines_match_the_rendered_file() {
    let conflict = sample();
    let resolutions = vec![
        ConflictResolution::Picked(vec![ConflictSide::Ours, ConflictSide::Theirs]),
        ConflictResolution::Custom("hand\n".into()),
    ];
    let rendered = conflict.render(&resolutions).unwrap();
    let lines = result_lines(&conflict, &resolutions);
    let joined: String = texts(&conflict, &lines)
        .iter()
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(joined, rendered);
}

#[test]
fn ticking_keeps_the_order_and_unticking_the_last_unresolves() {
    use ConflictResolution::{Picked, Unresolved};
    let ours = ConflictSide::Ours;
    let theirs = ConflictSide::Theirs;
    let one = toggle_pick(&Unresolved, ours);
    assert_eq!(one, Picked(vec![ours]));
    let both = toggle_pick(&one, theirs);
    assert_eq!(both, Picked(vec![ours, theirs]));
    assert_eq!(pick_order(&both, ours), Some(0));
    assert_eq!(pick_order(&both, theirs), Some(1));
    assert_eq!(pick_order(&one, ours), None);
    // Untick ours: theirs stays.
    let rest = toggle_pick(&both, ours);
    assert_eq!(rest, Picked(vec![theirs]));
    // Tick theirs first, then ours: the order follows the ticks.
    let reversed = toggle_pick(&toggle_pick(&Unresolved, theirs), ours);
    assert_eq!(reversed, Picked(vec![theirs, ours]));
    assert_eq!(toggle_pick(&rest, theirs), Unresolved);
    // A hand edit gives way to the tick.
    assert_eq!(
        toggle_pick(&ConflictResolution::Custom("x".into()), ours),
        Picked(vec![ours])
    );
}

#[test]
fn swapping_reverses_two_picks_only() {
    use ConflictResolution::{Picked, Unresolved};
    let (o, t) = (ConflictSide::Ours, ConflictSide::Theirs);
    assert_eq!(swap_order(&Picked(vec![o, t])), Picked(vec![t, o]));
    assert_eq!(swap_order(&Picked(vec![o])), Picked(vec![o]));
    assert_eq!(swap_order(&Unresolved), Unresolved);
}

#[test]
fn take_all_sets_every_conflict_to_one_side() {
    let all = take_all(3, ConflictSide::Theirs);
    assert_eq!(all.len(), 3);
    assert!(all
        .iter()
        .all(|r| *r == ConflictResolution::Picked(vec![ConflictSide::Theirs])));
    assert!(can_save(&all));
}

#[test]
fn save_needs_every_conflict_resolved_and_dirty_needs_a_pick() {
    use ConflictResolution::{Custom, Picked, Unresolved};
    let o = ConflictSide::Ours;
    assert!(can_save(&[]));
    assert!(!can_save(&[Unresolved]));
    assert!(!can_save(&[Picked(vec![o]), Unresolved]));
    assert!(!can_save(&[Picked(vec![])]));
    assert!(can_save(&[Picked(vec![o]), Custom(String::new())]));
    assert_eq!(
        unresolved_count(&[Unresolved, Picked(vec![o]), Picked(vec![])]),
        2
    );
    assert!(!is_dirty(&[Unresolved, Unresolved]));
    assert!(is_dirty(&[Unresolved, Picked(vec![o])]));
    assert!(!is_dirty(&[]));
}

#[test]
fn focus_steps_clamp_and_start_from_the_ends() {
    assert_eq!(step_focus(None, 0, 1), None);
    assert_eq!(step_focus(None, 3, 1), Some(0));
    assert_eq!(step_focus(None, 3, -1), Some(2));
    assert_eq!(step_focus(Some(0), 3, -1), Some(0));
    assert_eq!(step_focus(Some(1), 3, 1), Some(2));
    assert_eq!(step_focus(Some(2), 3, 1), Some(2));
}

#[test]
fn the_state_rebuilds_the_result_after_every_change() {
    let mut state = TextState::new(sample(), false);
    assert_eq!(state.focused, Some(0));
    state.toggle(0, ConflictSide::Ours);
    assert!(matches!(
        state.result[state.result_heads[0] + 1],
        ResultLine::Text { no: 2, .. }
    ));
    state.toggle(0, ConflictSide::Theirs);
    state.swap(0);
    assert_eq!(
        state.resolutions[0],
        ConflictResolution::Picked(vec![ConflictSide::Theirs, ConflictSide::Ours])
    );
    state.set_all(take_all(2, ConflictSide::Ours));
    assert!(can_save(&state.resolutions));
    assert!(state
        .result
        .iter()
        .all(|l| !matches!(l, ResultLine::Placeholder { .. })));
}

fn picked(side: ConflictSide) -> ConflictResolution {
    ConflictResolution::Picked(vec![side])
}

#[test]
fn a_text_area_edit_that_renders_like_the_picks_is_not_custom() {
    let mut state = TextState::new(sample(), false);
    state.toggle(0, ConflictSide::Ours);
    assert_eq!(state.edit_text(0), "x1\nx2");
    // Entering the edit changes nothing; the same text, with or without
    // the terminating newline, is still the picks.
    state.apply_edit(0, "x1\nx2".into(), 4);
    assert_eq!(state.resolutions[0], picked(ConflictSide::Ours));
    state.apply_edit(0, "x1\nx2\n".into(), 4);
    assert_eq!(state.resolutions[0], picked(ConflictSide::Ours));
    state.apply_edit(0, "x1\nz".into(), 4);
    assert_eq!(
        state.resolutions[0],
        ConflictResolution::Custom("x1\nz".into())
    );
    // Typing the text back ends the hand edit.
    state.apply_edit(0, "x1\nx2".into(), 4);
    assert_eq!(state.resolutions[0], picked(ConflictSide::Ours));
}

#[test]
fn reset_restores_the_picks_the_conflict_had_before_the_edit() {
    let mut state = TextState::new(sample(), false);
    state.toggle(0, ConflictSide::Theirs);
    state.toggle(0, ConflictSide::Ours);
    state.apply_edit(0, "hand".into(), 4);
    assert!(state.is_custom(0));
    // The picks are locked while edited.
    state.toggle(0, ConflictSide::Ours);
    state.swap(0);
    assert_eq!(
        state.resolutions[0],
        ConflictResolution::Custom("hand".into())
    );
    assert_eq!(state.edit_text(0), "hand");
    // (While the text area is open the region's rows are reserved blank.)
    state.set_editing(None);
    assert!(state
        .result
        .iter()
        .any(|l| l.text(&state.conflict) == Some("hand")));
    state.reset(0);
    assert_eq!(
        state.resolutions[0],
        ConflictResolution::Picked(vec![ConflictSide::Theirs, ConflictSide::Ours])
    );
    // A conflict that was unresolved goes back to unresolved.
    state.apply_edit(1, "typed".into(), 4);
    assert!(state.is_custom(1));
    state.reset(1);
    assert_eq!(state.resolutions[1], ConflictResolution::Unresolved);
    // Reset of a conflict that is not edited does nothing.
    state.reset(1);
    assert_eq!(state.resolutions[1], ConflictResolution::Unresolved);
}

#[test]
fn an_empty_hand_edit_resolves_and_deletes_the_region() {
    let mut state = TextState::new(sample(), false);
    state.apply_edit(0, "kept".into(), 4);
    assert!(!can_save(&state.resolutions));
    assert_eq!(state.edit_text(1), "");
    // The unresolved conflict has nothing to compare with: any change is
    // an edit, and an empty one is allowed.
    state.apply_edit(1, String::new(), 4);
    assert_eq!(
        state.resolutions[1],
        ConflictResolution::Custom(String::new())
    );
    assert!(can_save(&state.resolutions));
    assert!(is_dirty(&state.resolutions));
    assert_eq!(
        state.conflict.render(&state.resolutions).unwrap(),
        "a\nkept\nC\ns\n"
    );
}

#[test]
fn a_hand_edit_alone_makes_the_file_dirty() {
    assert!(is_dirty(&[
        ConflictResolution::Unresolved,
        ConflictResolution::Custom(String::new())
    ]));
    assert!(has_custom(&[
        ConflictResolution::Unresolved,
        ConflictResolution::Custom("x".into())
    ]));
    assert!(!has_custom(&[
        ConflictResolution::Unresolved,
        picked(ConflictSide::Ours)
    ]));
}

#[test]
fn take_all_replaces_hand_edits_and_forgets_their_picks() {
    let mut state = TextState::new(sample(), false);
    state.toggle(0, ConflictSide::Ours);
    state.apply_edit(0, "hand".into(), 4);
    state.set_all(take_all(2, ConflictSide::Theirs));
    assert!(!has_custom(&state.resolutions));
    assert_eq!(state.picks, state.resolutions);
    // Reset after take-all has nothing to restore.
    state.reset(0);
    assert_eq!(state.resolutions[0], picked(ConflictSide::Theirs));
}

#[test]
fn a_region_with_a_final_empty_line_survives_an_untouched_edit() {
    assert_eq!(lines_text(&[]), "");
    assert_eq!(lines_text(&["a"]), "a");
    assert_eq!(lines_text(&["a", ""]), "a\n\n");
    assert_eq!(lines_text(&[""]), "\n");
    // What the text area gives back reads as the same lines again.
    let conflict = sample();
    for lines in [vec![], vec!["a"], vec!["a", ""], vec![""], vec!["", ""]] {
        let back: Vec<String> = conflict
            .region_lines(0, &ConflictResolution::Custom(lines_text(&lines)))
            .into_iter()
            .map(|(text, _)| text)
            .collect();
        assert_eq!(back, lines);
    }
}

#[test]
fn the_edit_region_reserves_three_to_twelve_text_lines_of_rows() {
    assert_eq!(edit_rows(""), 4);
    assert_eq!(edit_rows("a\nb\nc"), 4);
    assert_eq!(edit_rows("a\nb\nc\nd\ne"), 5);
    assert_eq!(edit_rows(&"x\n".repeat(40)), 11);

    let conflict = sample();
    let lines = result_lines(
        &conflict,
        &[picked(ConflictSide::Ours), ConflictResolution::Unresolved],
    );
    let edited = with_edit_rows(lines.clone(), 0, 3);
    assert_eq!(edited.len(), lines.len() - 2 + 3);
    let at = edited
        .iter()
        .position(|l| matches!(l, ResultLine::EditRow { .. }))
        .unwrap();
    assert!(matches!(edited[at - 1], ResultLine::Head { index: 0 }));
    assert_eq!(
        edited[at..at + 3],
        [
            ResultLine::EditRow {
                index: 0,
                last: false
            },
            ResultLine::EditRow {
                index: 0,
                last: false
            },
            ResultLine::EditRow {
                index: 0,
                last: true
            },
        ]
    );
    // The other conflict keeps its placeholder; the edited unresolved one
    // swaps its own for the reserved rows.
    assert!(edited
        .iter()
        .any(|l| matches!(l, ResultLine::Placeholder { index: 1 })));
    let edited = with_edit_rows(lines, 1, 4);
    assert!(!edited
        .iter()
        .any(|l| matches!(l, ResultLine::Placeholder { .. })));
}

#[test]
fn the_state_reserves_rows_while_editing_and_drops_them_after() {
    let mut state = TextState::new(sample(), false);
    state.toggle(0, ConflictSide::Ours);
    let plain = state.result.len();
    state.set_editing(Some((0, 5)));
    assert_eq!(state.result.len(), plain - 2 + 5);
    state.apply_edit(0, "one".into(), 4);
    assert_eq!(
        state
            .result
            .iter()
            .filter(|l| matches!(l, ResultLine::EditRow { .. }))
            .count(),
        4
    );
    state.set_editing(None);
    assert!(!state
        .result
        .iter()
        .any(|l| matches!(l, ResultLine::EditRow { .. })));
}
#[test]
fn only_the_status_read_after_a_save_ends_the_wait() {
    // An unrelated status result must not end a save that is still running.
    assert_eq!(SaveState::Running.status_arrived(), SaveState::Running);
    assert_eq!(SaveState::Idle.status_arrived(), SaveState::Idle);
    // After a finished save the next status result ends the wait, whether
    // it was read or failed (the view calls `status_arrived` for both).
    assert_eq!(SaveState::SavedWaiting.status_arrived(), SaveState::Idle);
    assert!(SaveState::Running.is_busy());
    assert!(SaveState::SavedWaiting.is_busy());
    assert!(!SaveState::Idle.is_busy());
}

#[test]
fn typing_rebuilds_only_the_edited_region_and_matches_a_full_rebuild() {
    let full = |state: &TextState| {
        let lines = result_lines(&state.conflict, &state.resolutions);
        let lines = match state.editing {
            Some((index, rows)) => with_edit_rows(lines, index, rows),
            None => lines,
        };
        (result_heads(&lines), lines)
    };
    let mut state = TextState::new(sample(), false);
    // First edit enters the edit (a full rebuild), the rest are keystrokes.
    for (index, text, rows) in [
        (0, "x", 4),
        (0, "x\ny\nz", 4),
        (0, "x\ny\nz\nw\nv\nu", 5),
        (0, "", 4),
        (0, "one\ntwo", 4),
    ] {
        state.apply_edit(index, text.to_owned(), rows);
        let (heads, lines) = full(&state);
        assert_eq!(state.result, lines, "after {text:?}");
        assert_eq!(state.result_heads, heads, "after {text:?}");
    }
    // Another region after the first: its numbers follow the first's size.
    state.set_editing(None);
    for (text, rows) in [("p", 4), ("p\nq\nr\ns", 4), ("", 4)] {
        state.apply_edit(1, text.to_owned(), rows);
        let (heads, lines) = full(&state);
        assert_eq!(state.result, lines, "region 1 after {text:?}");
        assert_eq!(state.result_heads, heads);
    }
}

#[test]
fn the_result_takes_its_conflict_lines_from_the_model() {
    let conflict = sample();
    let resolutions = vec![
        ConflictResolution::Picked(vec![ConflictSide::Theirs, ConflictSide::Ours]),
        ConflictResolution::Custom("typed\nlines".into()),
    ];
    let from_model: Vec<String> = (0..2)
        .flat_map(|index| conflict.region_lines(index, &resolutions[index]))
        .map(|(text, _)| text)
        .collect();
    let lines = result_lines(&conflict, &resolutions);
    let shown: Vec<&str> = lines
        .iter()
        .filter_map(|line| match line {
            ResultLine::Text {
                source: Source::Custom(text),
                ..
            } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, from_model);
}

#[test]
fn deleting_kinds_know_which_side_has_no_file() {
    assert_eq!(Whole::DeletedByUs.absent_side(), Some(ConflictSide::Ours));
    assert_eq!(
        Whole::DeletedByThem.absent_side(),
        Some(ConflictSide::Theirs)
    );
    assert_eq!(Whole::AddedByUs.absent_side(), Some(ConflictSide::Theirs));
    assert_eq!(Whole::AddedByThem.absent_side(), Some(ConflictSide::Ours));
    assert_eq!(Whole::DeletedByBoth.absent_side(), None);
    assert_eq!(Whole::NotText.absent_side(), None);
}
