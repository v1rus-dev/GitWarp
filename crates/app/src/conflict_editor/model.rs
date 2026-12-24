//! The pure model of the conflict editor: rows, result lines, pick toggling
//! and the state of the open file.

use std::ops::Range;
use std::sync::Arc;

use git_core::{ConflictResolution, ConflictSegment, ConflictSide, TextConflict};

use super::ROW;

/// The line height of the result's text area and its border + padding
/// (`ui::TextArea`: 20 px lines, 6 px padding top and bottom, 1 px border).
const EDIT_LINE: f32 = 20.;
const EDIT_CHROME: f32 = 14.;

/// The line of each pane shown in a row (an index into that side's lines);
/// `None` is an alignment filler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cells {
    pub ours: Option<usize>,
    pub base: Option<usize>,
    pub theirs: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowKind {
    Stable,
    /// Only `side` changed the lines: they win without asking.
    Auto(ConflictSide),
    /// Both sides changed the lines the same way.
    Same,
    /// The header row of conflict `index` (no lines).
    ConflictHead {
        index: usize,
    },
    /// A line row of conflict `index`; `last` closes the box.
    Conflict {
        index: usize,
        last: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub kind: RowKind,
    pub cells: Cells,
}

/// One row per aligned line of the side panes. Without `show_base` the base
/// range does not take part in the alignment.
pub(crate) fn rows(conflict: &TextConflict, show_base: bool) -> Vec<Row> {
    let mut out = Vec::new();
    let mut conflict_index = 0;
    for segment in &conflict.segments {
        match segment {
            ConflictSegment::Stable { base, ours, theirs } => {
                aligned(&mut out, base, ours, theirs, show_base, |_| RowKind::Stable)
            }
            ConflictSegment::Auto {
                side,
                base,
                ours,
                theirs,
            } => aligned(&mut out, base, ours, theirs, show_base, |_| {
                RowKind::Auto(*side)
            }),
            ConflictSegment::Same { base, ours, theirs } => {
                aligned(&mut out, base, ours, theirs, show_base, |_| RowKind::Same)
            }
            ConflictSegment::Conflict { base, ours, theirs } => {
                let index = conflict_index;
                conflict_index += 1;
                out.push(Row {
                    kind: RowKind::ConflictHead { index },
                    cells: Cells::default(),
                });
                let before = out.len();
                aligned(&mut out, base, ours, theirs, show_base, |last| {
                    RowKind::Conflict { index, last }
                });
                if out.len() == before {
                    // A box needs a body row to close on.
                    out.push(Row {
                        kind: RowKind::Conflict { index, last: true },
                        cells: Cells::default(),
                    });
                }
            }
        }
    }
    out
}

/// Appends the rows of one segment: line `i` of every pane side by side, the
/// shorter panes padded with fillers. `kind` gets whether the row is the last.
fn aligned(
    out: &mut Vec<Row>,
    base: &Range<usize>,
    ours: &Range<usize>,
    theirs: &Range<usize>,
    show_base: bool,
    kind: impl Fn(bool) -> RowKind,
) {
    let count = ours
        .len()
        .max(theirs.len())
        .max(if show_base { base.len() } else { 0 });
    for offset in 0..count {
        let pick = |range: &Range<usize>| (offset < range.len()).then(|| range.start + offset);
        out.push(Row {
            kind: kind(offset + 1 == count),
            cells: Cells {
                ours: pick(ours),
                base: if show_base { pick(base) } else { None },
                theirs: pick(theirs),
            },
        });
    }
}

/// The row index of each conflict's header row.
pub(crate) fn head_rows(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter_map(|(ix, row)| matches!(row.kind, RowKind::ConflictHead { .. }).then_some(ix))
        .collect()
}

/// Where the text of a result line comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Ours(usize),
    Theirs(usize),
    /// One line of a hand-edited region.
    Custom(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResultLine {
    /// A line of the file; `region` is the conflict it belongs to and `last`
    /// closes that conflict's box.
    Text {
        no: usize,
        source: Source,
        region: Option<usize>,
        last: bool,
    },
    /// The small label above an automatically resolved region.
    AutoLabel { side: ConflictSide },
    /// The header row of conflict `index`.
    Head { index: usize },
    /// The body of an unresolved conflict.
    Placeholder { index: usize },
    /// The body of a resolved conflict that has no lines.
    Empty { index: usize },
    /// One reserved row of the region being hand-edited: the text area is laid
    /// over these rows. `last` closes the conflict's box.
    EditRow { index: usize, last: bool },
}

impl ResultLine {
    /// The text of a `Text` line.
    #[cfg(test)]
    pub(crate) fn text<'a>(&'a self, conflict: &'a TextConflict) -> Option<&'a str> {
        match self {
            Self::Text { source, .. } => Some(source.text(conflict)),
            _ => None,
        }
    }
}

impl Source {
    pub(crate) fn text<'a>(&'a self, conflict: &'a TextConflict) -> &'a str {
        match self {
            Self::Ours(ix) => &conflict.ours[*ix],
            Self::Theirs(ix) => &conflict.theirs[*ix],
            Self::Custom(text) => text,
        }
    }
}

/// The file as `resolutions` rebuild it, with the conflicts marked: the rows
/// of the result pane. Mirrors `TextConflict::render` (same lines, same order:
/// a conflict's lines come from `TextConflict::region_lines`); an unresolved
/// conflict contributes a placeholder instead of lines.
pub(crate) fn result_lines(
    conflict: &TextConflict,
    resolutions: &[ConflictResolution],
) -> Vec<ResultLine> {
    let mut out = Vec::new();
    let mut no = 0;
    let mut index = 0;
    for segment in &conflict.segments {
        match segment {
            ConflictSegment::Stable { ours, .. } | ConflictSegment::Same { ours, .. } => {
                for ix in ours.clone() {
                    no += 1;
                    out.push(ResultLine::Text {
                        no,
                        source: Source::Ours(ix),
                        region: None,
                        last: false,
                    });
                }
            }
            ConflictSegment::Auto {
                side, ours, theirs, ..
            } => {
                let range = match side {
                    ConflictSide::Ours => ours,
                    ConflictSide::Theirs => theirs,
                };
                if !range.is_empty() {
                    out.push(ResultLine::AutoLabel { side: *side });
                }
                for ix in range.clone() {
                    no += 1;
                    out.push(ResultLine::Text {
                        no,
                        source: match side {
                            ConflictSide::Ours => Source::Ours(ix),
                            ConflictSide::Theirs => Source::Theirs(ix),
                        },
                        region: None,
                        last: false,
                    });
                }
            }
            ConflictSegment::Conflict { .. } => {
                out.push(ResultLine::Head { index });
                let resolution = resolutions
                    .get(index)
                    .unwrap_or(&ConflictResolution::Unresolved);
                let (body, lines) = region_body(conflict, index, resolution, no, None);
                out.extend(body);
                no += lines;
                index += 1;
            }
        }
    }
    out
}

/// The result rows under the header of conflict `index` for `resolution`, and
/// how many file lines they are. `first_no` is the number of file lines
/// before the region; `edit_rows` reserves that many rows for the text area
/// instead of the region's lines.
fn region_body(
    conflict: &TextConflict,
    index: usize,
    resolution: &ConflictResolution,
    first_no: usize,
    edit_rows: Option<usize>,
) -> (Vec<ResultLine>, usize) {
    let lines = if is_unresolved(resolution) {
        Vec::new()
    } else {
        conflict.region_lines(index, resolution)
    };
    let count = lines.len();
    if let Some(rows) = edit_rows {
        let body = (0..rows)
            .map(|row| ResultLine::EditRow {
                index,
                last: row + 1 == rows,
            })
            .collect();
        return (body, count);
    }
    let mut body: Vec<ResultLine> = Vec::with_capacity(count.max(1));
    if is_unresolved(resolution) {
        body.push(ResultLine::Placeholder { index });
    } else if lines.is_empty() {
        body.push(ResultLine::Empty { index });
    } else {
        for (offset, (text, _)) in lines.into_iter().enumerate() {
            body.push(ResultLine::Text {
                no: first_no + offset + 1,
                source: Source::Custom(text),
                region: Some(index),
                last: offset + 1 == count,
            });
        }
    }
    (body, count)
}

/// The text a text area starts from for a region made of `lines`. A final
/// empty line gets one more `\n`, because a single final newline would be read
/// back as a terminator and drop that line.
fn lines_text(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    if lines.last().is_some_and(|line| line.is_empty()) {
        text.push('\n');
    }
    text
}

/// The text area height of a region of `text`, in result rows (it is laid over
/// that many reserved rows): 3 to 12 lines of the area, then it scrolls.
pub(crate) fn edit_rows(text: &str) -> usize {
    let lines = text.split('\n').count().clamp(3, 12);
    let height = lines as f32 * EDIT_LINE + EDIT_CHROME;
    (height / ROW).ceil() as usize
}

/// Replaces the body of conflict `index` (its text, placeholder or empty-note
/// rows) by `rows` reserved edit rows.
pub(crate) fn with_edit_rows(lines: Vec<ResultLine>, index: usize, rows: usize) -> Vec<ResultLine> {
    let in_body = |line: &ResultLine| match line {
        ResultLine::Text { region, .. } => *region == Some(index),
        ResultLine::Placeholder { index: at } | ResultLine::Empty { index: at } => *at == index,
        _ => false,
    };
    let mut out = Vec::with_capacity(lines.len() + rows);
    let mut inserted = false;
    for line in lines {
        if !in_body(&line) {
            out.push(line);
        } else if !inserted {
            inserted = true;
            out.extend((0..rows).map(|row| ResultLine::EditRow {
                index,
                last: row + 1 == rows,
            }));
        }
    }
    out
}

/// The result row index of each conflict's header row.
pub(crate) fn result_heads(lines: &[ResultLine]) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(ix, line)| matches!(line, ResultLine::Head { .. }).then_some(ix))
        .collect()
}

/// Whether `resolution` still needs a decision.
pub(crate) fn is_unresolved(resolution: &ConflictResolution) -> bool {
    match resolution {
        ConflictResolution::Unresolved => true,
        ConflictResolution::Picked(sides) => sides.is_empty(),
        ConflictResolution::Custom(_) => false,
    }
}

pub(crate) fn unresolved_count(resolutions: &[ConflictResolution]) -> usize {
    resolutions.iter().filter(|r| is_unresolved(r)).count()
}

/// Save is live when no conflict is left open.
pub(crate) fn can_save(resolutions: &[ConflictResolution]) -> bool {
    unresolved_count(resolutions) == 0
}

/// Whether the user changed anything (leaving then asks to confirm).
pub(crate) fn is_dirty(resolutions: &[ConflictResolution]) -> bool {
    resolutions
        .iter()
        .any(|r| *r != ConflictResolution::Unresolved)
}

/// Ticks or unticks `side`. Ticking appends to the pick order; unticking the
/// last side makes the conflict unresolved again. A hand edit is replaced by
/// the tick (the view never offers one: ticks are disabled while edited).
pub(crate) fn toggle_pick(current: &ConflictResolution, side: ConflictSide) -> ConflictResolution {
    let mut sides = match current {
        ConflictResolution::Picked(sides) => sides.clone(),
        _ => Vec::new(),
    };
    if let Some(at) = sides.iter().position(|s| *s == side) {
        sides.remove(at);
    } else {
        sides.push(side);
    }
    if sides.is_empty() {
        ConflictResolution::Unresolved
    } else {
        ConflictResolution::Picked(sides)
    }
}

/// Reverses the order of a two-side pick; anything else stays.
pub(crate) fn swap_order(current: &ConflictResolution) -> ConflictResolution {
    match current {
        ConflictResolution::Picked(sides) if sides.len() == 2 => {
            ConflictResolution::Picked(vec![sides[1], sides[0]])
        }
        other => other.clone(),
    }
}

/// Whether any conflict is hand-edited.
pub(crate) fn has_custom(resolutions: &[ConflictResolution]) -> bool {
    resolutions
        .iter()
        .any(|r| matches!(r, ConflictResolution::Custom(_)))
}

/// Every conflict set to the single side `side`.
pub(crate) fn take_all(count: usize, side: ConflictSide) -> Vec<ConflictResolution> {
    vec![ConflictResolution::Picked(vec![side]); count]
}

/// The 0-based tick position of `side` in the pick when both sides are
/// ticked (the badge shows it); `None` when the order does not matter.
pub(crate) fn pick_order(current: &ConflictResolution, side: ConflictSide) -> Option<usize> {
    match current {
        ConflictResolution::Picked(sides) if sides.len() == 2 => {
            sides.iter().position(|s| *s == side)
        }
        _ => None,
    }
}

pub(crate) fn is_picked(current: &ConflictResolution, side: ConflictSide) -> bool {
    matches!(current, ConflictResolution::Picked(sides) if sides.contains(&side))
}

/// The conflict to focus after moving `delta` from `current` (clamped; no
/// wrap-around). `None` when the file has no conflicts.
pub(crate) fn step_focus(current: Option<usize>, count: usize, delta: isize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let from = current.map_or(if delta >= 0 { -1 } else { count as isize }, |c| c as isize);
    Some((from + delta).clamp(0, count as isize - 1) as usize)
}

/// The line ranges of each conflict, in order: `(base, ours, theirs)`.
fn conflict_ranges(conflict: &TextConflict) -> Vec<(Range<usize>, Range<usize>, Range<usize>)> {
    conflict
        .segments
        .iter()
        .filter_map(|segment| match segment {
            ConflictSegment::Conflict { base, ours, theirs } => {
                Some((base.clone(), ours.clone(), theirs.clone()))
            }
            _ => None,
        })
        .collect()
}

// ───────────────────────────── view state ─────────────────────────────

/// A conflict that has no lines to merge: only a whole side can be kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whole {
    Binary,
    /// Not UTF-8 text (or a filtered file): not editable line by line.
    NotText,
    Symlink,
    Submodule,
    /// We deleted the file, they changed it.
    DeletedByUs,
    /// They deleted the file, we changed it.
    DeletedByThem,
    /// Only we added the file.
    AddedByUs,
    /// Only they added the file.
    AddedByThem,
    /// Both sides deleted the file.
    DeletedByBoth,
}

impl Whole {
    /// The side that does not have the file (taking it deletes the file);
    /// `None` when both sides have it, or when neither does.
    pub(super) fn absent_side(self) -> Option<ConflictSide> {
        match self {
            Self::DeletedByUs | Self::AddedByThem => Some(ConflictSide::Ours),
            Self::DeletedByThem | Self::AddedByUs => Some(ConflictSide::Theirs),
            _ => None,
        }
    }
}

/// Where a save stands. A finished job leaves the editor waiting for the
/// status read that follows it, so the file cannot be saved twice; only that
/// read (successful or not) ends the wait. A status read that has nothing to
/// do with the save must not end a save that is still running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SaveState {
    #[default]
    Idle,
    /// The job is running.
    Running,
    /// The job succeeded; the status read is pending.
    SavedWaiting,
}

impl SaveState {
    pub(super) fn is_busy(self) -> bool {
        self != Self::Idle
    }

    /// A status read finished (`Ok` or `Err`).
    pub(super) fn status_arrived(self) -> Self {
        match self {
            Self::SavedWaiting => Self::Idle,
            other => other,
        }
    }
}

pub(super) struct TextState {
    pub(super) conflict: Arc<TextConflict>,
    pub(super) ranges: Vec<(Range<usize>, Range<usize>, Range<usize>)>,
    /// What `render` gets: the picks of each conflict, or `Custom` after a
    /// hand edit.
    pub(super) resolutions: Vec<ConflictResolution>,
    /// The picks of each conflict (never `Custom`), kept under a hand edit so
    /// "Reset to picks" can restore them.
    picks: Vec<ConflictResolution>,
    pub(super) rows: Vec<Row>,
    pub(super) head_rows: Vec<usize>,
    pub(super) result: Vec<ResultLine>,
    pub(super) result_heads: Vec<usize>,
    /// The number of file lines each conflict's region has now, so a keystroke
    /// can renumber the lines after it without rebuilding the whole result.
    region_counts: Vec<usize>,
    pub(super) focused: Option<usize>,
    /// The conflict whose result region shows the text area, and the number
    /// of result rows reserved for it.
    pub(super) editing: Option<(usize, usize)>,
}

impl TextState {
    pub(super) fn new(conflict: TextConflict, show_base: bool) -> Self {
        let resolutions = conflict.unresolved();
        let focused = (!resolutions.is_empty()).then_some(0);
        let mut state = Self {
            ranges: conflict_ranges(&conflict),
            conflict: Arc::new(conflict),
            picks: resolutions.clone(),
            resolutions,
            rows: Vec::new(),
            head_rows: Vec::new(),
            result: Vec::new(),
            result_heads: Vec::new(),
            region_counts: Vec::new(),
            focused,
            editing: None,
        };
        state.rebuild_rows(show_base);
        state.rebuild_result();
        state
    }

    pub(super) fn rebuild_rows(&mut self, show_base: bool) {
        self.rows = rows(&self.conflict, show_base);
        self.head_rows = head_rows(&self.rows);
    }

    fn rebuild_result(&mut self) {
        let lines = result_lines(&self.conflict, &self.resolutions);
        self.region_counts = vec![0; self.resolutions.len()];
        for line in &lines {
            if let ResultLine::Text {
                region: Some(index),
                ..
            } = line
            {
                self.region_counts[*index] += 1;
            }
        }
        self.result = match self.editing {
            Some((index, rows)) => with_edit_rows(lines, index, rows),
            None => lines,
        };
        self.result_heads = result_heads(&self.result);
    }

    /// Replaces every conflict's state (take-all): hand edits go too.
    pub(super) fn set_all(&mut self, resolutions: Vec<ConflictResolution>) {
        self.picks = resolutions.clone();
        self.resolutions = resolutions;
        self.editing = None;
        self.rebuild_result();
    }

    pub(super) fn is_custom(&self, index: usize) -> bool {
        matches!(
            self.resolutions.get(index),
            Some(ConflictResolution::Custom(_))
        )
    }

    /// Ticks `side` of conflict `index`. Ignored while it is hand-edited
    /// (the checkboxes are disabled until "Reset to picks").
    pub(super) fn toggle(&mut self, index: usize, side: ConflictSide) {
        if self.is_custom(index) {
            return;
        }
        if let Some(current) = self.picks.get(index) {
            self.picks[index] = toggle_pick(current, side);
            self.resolutions[index] = self.picks[index].clone();
            self.rebuild_result();
        }
    }

    pub(super) fn swap(&mut self, index: usize) {
        if self.is_custom(index) {
            return;
        }
        if let Some(current) = self.picks.get(index) {
            self.picks[index] = swap_order(current);
            self.resolutions[index] = self.picks[index].clone();
            self.rebuild_result();
        }
    }

    /// The lines conflict `index` renders from its picks (`None` while it has
    /// none: an edit then has nothing to compare with).
    fn picked_lines(&self, index: usize) -> Option<Vec<String>> {
        let picks = self.picks.get(index)?;
        if is_unresolved(picks) {
            return None;
        }
        Some(
            self.conflict
                .region_lines(index, picks)
                .into_iter()
                .map(|(text, _)| text)
                .collect(),
        )
    }

    /// The text the text area of conflict `index` starts from: the hand edit,
    /// else the lines of the picks (empty while unresolved).
    pub(super) fn edit_text(&self, index: usize) -> String {
        match self.resolutions.get(index) {
            Some(ConflictResolution::Custom(text)) => text.clone(),
            _ => {
                let lines = self.picked_lines(index).unwrap_or_default();
                lines_text(&lines.iter().map(String::as_str).collect::<Vec<_>>())
            }
        }
    }

    /// The text area of conflict `index` now holds `text`. It becomes a hand
    /// edit when it renders differently from the picks; an unresolved conflict
    /// has no picks to compare with, so any change makes it one. (Entering the
    /// edit without typing never gets here.)
    ///
    /// Only the edited region's rows are rebuilt (see [`Self::update_region`]):
    /// this runs on every keystroke, and the result of a big file is big.
    pub(super) fn apply_edit(&mut self, index: usize, text: String, rows: usize) {
        if index >= self.resolutions.len() {
            return;
        }
        let same = self.picked_lines(index).is_some_and(|picked| {
            let typed = self
                .conflict
                .region_lines(index, &ConflictResolution::Custom(text.clone()));
            picked.len() == typed.len() && picked.iter().zip(&typed).all(|(a, (b, _))| a == b)
        });
        self.resolutions[index] = if same {
            self.picks[index].clone()
        } else {
            ConflictResolution::Custom(text)
        };
        let already_editing = self.editing.is_some_and(|(at, _)| at == index);
        self.editing = Some((index, rows));
        if already_editing {
            self.update_region(index);
        } else {
            self.rebuild_result();
        }
    }

    /// Rebuilds the rows of conflict `index` only, shifting the line numbers
    /// and header rows after it by what its line and row counts changed by.
    fn update_region(&mut self, index: usize) {
        let Some(&head) = self.result_heads.get(index) else {
            return;
        };
        let in_body = |line: &ResultLine| match line {
            ResultLine::Text { region, .. } => *region == Some(index),
            ResultLine::Placeholder { index: at }
            | ResultLine::Empty { index: at }
            | ResultLine::EditRow { index: at, .. } => *at == index,
            _ => false,
        };
        let old_len = self.result[head + 1..]
            .iter()
            .take_while(|line| in_body(line))
            .count();
        let first_no = self.result[..head]
            .iter()
            .rev()
            .find_map(|line| match line {
                ResultLine::Text { no, .. } => Some(*no),
                _ => None,
            })
            .unwrap_or(0);
        let edit_rows = self.editing.filter(|(at, _)| *at == index).map(|(_, r)| r);
        let (body, lines) = region_body(
            &self.conflict,
            index,
            &self.resolutions[index],
            first_no,
            edit_rows,
        );
        let row_delta = body.len() as isize - old_len as isize;
        let line_delta = lines as isize - self.region_counts[index] as isize;
        self.region_counts[index] = lines;
        let end = head + 1 + body.len();
        self.result.splice(head + 1..head + 1 + old_len, body);
        if line_delta != 0 {
            for line in &mut self.result[end..] {
                if let ResultLine::Text { no, .. } = line {
                    *no = (*no as isize + line_delta) as usize;
                }
            }
        }
        if row_delta != 0 {
            for later in &mut self.result_heads[index + 1..] {
                *later = (*later as isize + row_delta) as usize;
            }
        }
    }

    /// "Reset to picks": the picks the conflict had before the edit.
    pub(super) fn reset(&mut self, index: usize) {
        if self.is_custom(index) {
            self.resolutions[index] = self.picks[index].clone();
            self.rebuild_result();
        }
    }

    /// Reserves `rows` result rows for the text area of conflict `index`
    /// (`None`: back to the plain rows).
    pub(super) fn set_editing(&mut self, editing: Option<(usize, usize)>) {
        if self.editing != editing {
            self.editing = editing;
            self.rebuild_result();
        }
    }
}

#[cfg(test)]
mod tests;
