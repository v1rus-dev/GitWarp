//! The history table's column geometry and the fitting of ref badges.

use std::collections::{HashMap, HashSet};

use gpui::{px, FontWeight, Pixels, SharedString, TextRun, Window};

use git_core::{Head, Oid, Ref};
use git_graph::ColumnGeometry;
use ui::metrics::{FONT_UI, FS_XS};
use ui::RefKind;

use crate::graph_paint::lane_centre;
use crate::hosting_status::{HostingView, PrBadgeView};
use crate::settings::{
    AUTHOR_WIDTH_DEFAULT, AUTHOR_WIDTH_MIN, DATE_WIDTH_DEFAULT, DATE_WIDTH_MIN,
    GRAPH_WIDTH_DEFAULT, GRAPH_WIDTH_MIN, HASH_WIDTH_DEFAULT, HASH_WIDTH_MIN,
};

/// The gap between the history table's columns.
pub(super) const COL_GAP: f32 = 18.;
/// The pane widths where the table drops a column, as the design's container
/// queries do: 560 px loses Hash, 460 px loses Author.
const PANE_MEDIUM: f32 = 560.;
const PANE_NARROW: f32 = 460.;
/// The summary column is flexible; a fixed column may never be dragged so far
/// that it leaves the summary less room than this.
pub(super) const SUMMARY_MIN: f32 = 80.;
/// The header and the rows share this side margin and padding.
pub(super) const SIDE_MARGIN: f32 = 6.;
pub(super) const PAD_LEFT: f32 = 14.;
pub(super) const PAD_RIGHT: f32 = 18.;
/// The graph column never gets narrower than this, even with one lane.
pub(super) const GRAPH_MIN: f32 = GRAPH_WIDTH_MIN;
/// Fitting the graph to its content never widens it past this, and leaves this
/// much room beside the lanes.
pub(super) const GRAPH_FIT_MAX: f32 = 420.;
const GRAPH_FIT_PAD: f32 = 8.;
/// The summary column is flexible; its skeleton bars are percentages of this.
pub(super) const SKELETON_SUMMARY_REF: f32 = 360.;
/// Skeleton rows shown until the first page of history arrives.
pub(super) const SKELETON_ROWS: usize = 10;
/// The gap between a row's ref badges and the summary text (the summary cell's
/// flex gap).
pub(super) const BADGE_GAP: f32 = 6.;
/// How faint the branch filter's fork-point row is drawn.
pub(super) const FORK_ROW_OPACITY: f32 = 0.62;
/// The widest a badge label may get; a longer ref name is ellipsized.
pub(super) const BADGE_LABEL_MAX: f32 = 160.;
/// A badge's label is wrapped in 6 px padding and a 1 px border on each side;
/// a kind with an icon adds the 11 px icon and its 3 px gap.
const BADGE_PADDING: f32 = 14.;
const BADGE_ICON: f32 = 14.;
/// The space between a local badge's label and its `+origin` remote suffix.
const BADGE_SUFFIX_GAP: f32 = 4.;
/// The narrowest room the summary text keeps beside its badges, and at most
/// 40 % of the cell when the cell is narrower than 200 px.
const BADGE_TEXT_MIN: f32 = 80.;

/// Width reserved for a row's pull request badge: icon, `#1234` and padding.
pub(super) const PR_BADGE_WIDTH: f32 = 46.;

/// The pull request badge of a local branch badge (the current branch's HEAD
/// badge included), with the branch it belongs to.
pub(super) fn pr_badge_of<'a>(
    hosting: &'a HostingView,
    spec: &'a BadgeSpec,
) -> Option<(&'a str, &'a PrBadgeView)> {
    matches!(spec.kind, RefKind::Local | RefKind::Head)
        .then(|| {
            hosting
                .badge(&spec.label)
                .map(|badge| (spec.label.as_ref(), badge))
        })
        .flatten()
}

/// The muted tail of a merged local/remote badge: `+origin` for one remote,
/// `+2` for several (their menus still list every ref).
pub(super) fn remote_suffix(remotes: &[SharedString]) -> Option<SharedString> {
    match remotes {
        [] => None,
        [remote] => Some(format!("+{remote}").into()),
        several => Some(format!("+{}", several.len()).into()),
    }
}

/// One ref badge on a history row, derived from HEAD and the refs once they
/// load — never per frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadgeSpec {
    pub kind: RefKind,
    /// The label inside the badge: the short branch/tag name, or `HEAD`.
    pub label: SharedString,
    /// The full ref name, shown on hover.
    pub tooltip: SharedString,
    /// The remotes whose branch of the same name is on this commit. A local
    /// branch and its remote counterparts then render as one badge with a
    /// `+origin` suffix instead of two badges.
    pub remotes: Vec<SharedString>,
}

/// How many of a row's badges fit beside its summary text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadgeFit {
    /// Badges shown in order; the first (HEAD) is always among them.
    pub shown: usize,
    /// Whether the rest collapse into one "+N" badge.
    pub collapsed: bool,
}

/// Pick the badges that fit in `available` px, leaving the summary text
/// `min(80, 0.4·available)` px.
///
/// Badges are taken in order and the first one (HEAD) is always shown. Hidden
/// badges become one "+N" badge of `plus_width`, which must also fit. A
/// degenerate cell narrower than the first badge still shows that badge alone.
pub fn badge_overflow(widths: &[f32], available: f32, gap: f32, plus_width: f32) -> BadgeFit {
    let count = widths.len();
    if count == 0 {
        return BadgeFit {
            shown: 0,
            collapsed: false,
        };
    }
    let available = available.max(0.);
    let text_min = (available * 0.4).min(BADGE_TEXT_MIN);
    let fits = |shown: usize, plus: bool| {
        let used: f32 = widths[..shown].iter().sum();
        let trailing = if plus { plus_width + gap } else { 0. };
        used + trailing + shown as f32 * gap + text_min <= available
    };
    if fits(count, false) {
        return BadgeFit {
            shown: count,
            collapsed: false,
        };
    }
    for shown in (1..count).rev() {
        if fits(shown, true) {
            return BadgeFit {
                shown,
                collapsed: true,
            };
        }
    }
    // HEAD never hides, even when nothing else fits.
    BadgeFit {
        shown: 1,
        collapsed: count > 1,
    }
}

/// The badge specs for every commit, keyed by commit id.
///
/// Built once when HEAD and the refs load: the current branch is the HEAD
/// badge (never also a local one), symbolic `origin/HEAD` remotes, stashes and
/// other refs are hidden, and the order is HEAD, local, remote, tag with
/// alphabetical names inside a kind.
///
/// A local branch (or HEAD's branch) and its same-named remote branches on the
/// same commit become one badge carrying [`BadgeSpec::remotes`]; a remote
/// branch on another commit stays a badge of its own.
pub fn build_badges(head: Option<&Head>, refs: &[Ref]) -> HashMap<Oid, Vec<BadgeSpec>> {
    let mut badges: HashMap<Oid, Vec<BadgeSpec>> = HashMap::new();
    let current_branch = match head {
        Some(Head::Branch { name, .. }) => Some(name.as_str()),
        Some(Head::Detached(_)) | None => None,
    };

    // Remote branches by the commit and local branch name they would check out
    // as, plus the ones that merge into a local or HEAD badge.
    let mut remote_names: HashMap<(Oid, &str), Vec<&str>> = HashMap::new();
    let mut merged: HashSet<&str> = HashSet::new();
    for reference in refs
        .iter()
        .filter(|reference| reference.kind == git_core::RefKind::RemoteBranch)
    {
        let Some((remote, leaf)) = reference.name.split_once('/') else {
            continue;
        };
        if remote.is_empty() || leaf.is_empty() || leaf == "HEAD" {
            continue;
        }
        remote_names
            .entry((reference.target, leaf))
            .or_default()
            .push(remote);
        let local_here = refs.iter().any(|local| {
            local.kind == git_core::RefKind::LocalBranch
                && local.target == reference.target
                && local.name == leaf
                && Some(local.name.as_str()) != current_branch
        });
        let head_here = matches!(
            head,
            Some(Head::Branch { name, target })
                if name == leaf && *target == Some(reference.target)
        );
        if local_here || head_here {
            merged.insert(reference.full_name.as_str());
        }
    }
    for remotes in remote_names.values_mut() {
        remotes.sort_unstable();
        remotes.dedup();
    }
    let remotes_for = |target: Oid, branch: &str| -> Vec<SharedString> {
        remote_names
            .get(&(target, branch))
            .map(|remotes| remotes.iter().map(|remote| (*remote).into()).collect())
            .unwrap_or_default()
    };

    match head {
        Some(Head::Branch {
            name,
            target: Some(target),
        }) => badges.entry(*target).or_default().push(BadgeSpec {
            kind: RefKind::Head,
            label: name.as_str().into(),
            tooltip: format!("refs/heads/{name}").into(),
            remotes: remotes_for(*target, name),
        }),
        Some(Head::Branch { target: None, .. }) => {}
        Some(Head::Detached(oid)) => badges.entry(*oid).or_default().push(BadgeSpec {
            kind: RefKind::Head,
            label: "HEAD".into(),
            tooltip: "HEAD".into(),
            remotes: Vec::new(),
        }),
        None => {}
    }

    for (source, kind) in [
        (git_core::RefKind::LocalBranch, RefKind::Local),
        (git_core::RefKind::RemoteBranch, RefKind::Remote),
        (git_core::RefKind::Tag, RefKind::Tag),
    ] {
        let mut group: Vec<&Ref> = refs
            .iter()
            .filter(|reference| reference.kind == source)
            // The current branch is drawn once, as the HEAD badge.
            .filter(|reference| {
                !(kind == RefKind::Local && Some(reference.name.as_str()) == current_branch)
            })
            // `origin/HEAD` is a symbolic duplicate of a real remote branch.
            .filter(|reference| !(kind == RefKind::Remote && reference.name.ends_with("/HEAD")))
            // A remote merged into a local/HEAD badge is drawn there.
            .filter(|reference| {
                !(kind == RefKind::Remote && merged.contains(reference.full_name.as_str()))
            })
            .collect();
        group.sort_by(|a, b| a.name.cmp(&b.name));
        for reference in group {
            let remotes = if kind == RefKind::Local {
                remotes_for(reference.target, &reference.name)
            } else {
                Vec::new()
            };
            badges.entry(reference.target).or_default().push(BadgeSpec {
                kind,
                label: reference.name.clone().into(),
                tooltip: reference.full_name.clone().into(),
                remotes,
            });
        }
    }
    badges
}

/// The width of the flexible summary column: the pane minus the side margins,
/// the row padding, the fixed columns and the gaps between the present
/// columns.
pub fn summary_width(pane_width: f32, columns: Columns) -> f32 {
    let mut fixed = columns.graph + columns.date;
    let mut count = 3; // graph, summary, date
    if let Some(author) = columns.author {
        fixed += author;
        count += 1;
    }
    if let Some(hash) = columns.hash {
        fixed += hash;
        count += 1;
    }
    (pane_width - 2. * SIDE_MARGIN - PAD_LEFT - PAD_RIGHT - fixed - (count - 1) as f32 * COL_GAP)
        .max(0.)
}

/// A badge face, as far as text measurement is concerned: the weight and
/// whether an icon and its gap precede the label.
fn badge_face(kind: RefKind) -> (FontWeight, f32) {
    let icon = if kind == RefKind::Overflow {
        0.
    } else {
        BADGE_ICON
    };
    let weight = if kind == RefKind::Remote {
        FontWeight::MEDIUM
    } else {
        FontWeight::SEMIBOLD
    };
    (weight, icon)
}

/// Measures one badge's full width with the window's text system, caching the
/// result per label and kind. Only badges of the rows being painted are
/// measured.
pub(super) fn measure_badge(
    window: &Window,
    label: &SharedString,
    kind: RefKind,
    remote_suffix: Option<&SharedString>,
    cache: &mut HashMap<(SharedString, RefKind, Option<SharedString>), Pixels>,
) -> Pixels {
    let key = (label.clone(), kind, remote_suffix.cloned());
    if let Some(width) = cache.get(&key) {
        return *width;
    }
    let (weight, icon) = badge_face(kind);
    let mut font = gpui::font(FONT_UI);
    font.weight = weight;
    let run = TextRun {
        len: label.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let text = window
        .text_system()
        .layout_line(label, FS_XS, &[run], None)
        .width
        .min(px(BADGE_LABEL_MAX));
    let mut width = text + px(BADGE_PADDING + icon);
    if let Some(suffix) = remote_suffix {
        let mut font = gpui::font(FONT_UI);
        font.weight = FontWeight::MEDIUM;
        let run = TextRun {
            len: suffix.len(),
            font,
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let suffix = window
            .text_system()
            .layout_line(suffix, FS_XS, &[run], None)
            .width;
        width += px(BADGE_SUFFIX_GAP) + suffix;
    }
    cache.insert(key, width);
    width
}

/// The history table's columns for one pane width, shared by the header, the
/// rows and the skeleton rows so the three stay aligned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Columns {
    /// Width of the graph column.
    pub graph: f32,
    /// Width of the author column; `None` once the pane is too narrow.
    pub author: Option<f32>,
    /// Width of the date column.
    pub date: f32,
    /// Width of the hash column; `None` once the pane is too narrow.
    pub hash: Option<f32>,
}

/// A fixed-width column the grips can resize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResizeColumn {
    Graph,
    Author,
    Date,
    Hash,
}

impl ResizeColumn {
    /// The narrowest the column may get.
    pub(super) fn min(self) -> f32 {
        match self {
            Self::Graph => GRAPH_MIN,
            Self::Author => AUTHOR_WIDTH_MIN,
            Self::Date => DATE_WIDTH_MIN,
            Self::Hash => HASH_WIDTH_MIN,
        }
    }

    /// The width a double-click restores.
    pub(super) fn default_width(self) -> f32 {
        match self {
            Self::Graph => GRAPH_WIDTH_DEFAULT,
            Self::Author => AUTHOR_WIDTH_DEFAULT,
            Self::Date => DATE_WIDTH_DEFAULT,
            Self::Hash => HASH_WIDTH_DEFAULT,
        }
    }

    /// The drag direction: the graph's grip sits on its right edge, so moving
    /// right widens it; the others sit on their left edge, so moving right
    /// narrows them.
    pub(super) fn drag_sign(self) -> f32 {
        match self {
            Self::Graph => 1.,
            Self::Author | Self::Date | Self::Hash => -1.,
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Graph => "history-graph-grip",
            Self::Author => "history-author-grip",
            Self::Date => "history-date-grip",
            Self::Hash => "history-hash-grip",
        }
    }
}

/// The table layout for a history pane `pane_width` wide with the user widths
/// of the four resizable columns.
///
/// The hash column goes at 560 px and the author column at 460 px. Otherwise
/// the saved widths are used as they are (each at least its own minimum); no
/// fixed cap applies, only the pane's room and the summary's minimum.
pub fn columns(
    pane_width: f32,
    graph_width: f32,
    author_width: f32,
    date_width: f32,
    hash_width: f32,
) -> Columns {
    let graph = clamp_graph_width(graph_width);
    let author = clamp_width(author_width, AUTHOR_WIDTH_MIN, AUTHOR_WIDTH_DEFAULT);
    let date = clamp_width(date_width, DATE_WIDTH_MIN, DATE_WIDTH_DEFAULT);
    let hash = clamp_width(hash_width, HASH_WIDTH_MIN, HASH_WIDTH_DEFAULT);

    let mut table = if pane_width <= PANE_NARROW {
        Columns {
            graph,
            author: None,
            date,
            hash: None,
        }
    } else if pane_width <= PANE_MEDIUM {
        Columns {
            graph,
            author: Some(author),
            date,
            hash: None,
        }
    } else {
        Columns {
            graph,
            author: Some(author),
            date,
            hash: Some(hash),
        }
    };
    // Keep the summary's minimum even when a saved width no longer fits the
    // pane (a window may have shrunk since the drag). Later clamps only shrink
    // the total, so one pass leaves the table within the pane's room.
    table.graph = clamp_column_width(ResizeColumn::Graph, table.graph, pane_width, table);
    if let Some(author) = table.author {
        table.author = Some(clamp_column_width(
            ResizeColumn::Author,
            author,
            pane_width,
            table,
        ));
    }
    table.date = clamp_column_width(ResizeColumn::Date, table.date, pane_width, table);
    if let Some(hash) = table.hash {
        table.hash = Some(clamp_column_width(
            ResizeColumn::Hash,
            hash,
            pane_width,
            table,
        ));
    }
    table
}

/// Clamps a resized (or saved) column width to its own minimum and to the room
/// the pane leaves after the other fixed columns, the gaps and the summary's
/// minimum. There is deliberately no fixed maximum.
pub(super) fn clamp_column_width(
    column: ResizeColumn,
    requested: f32,
    pane_width: f32,
    columns: Columns,
) -> f32 {
    let panel = pane_width - 2. * SIDE_MARGIN - PAD_LEFT - PAD_RIGHT;
    let count = 3 + usize::from(columns.author.is_some()) + usize::from(columns.hash.is_some());
    let gaps = (count - 1) as f32 * COL_GAP;
    let others =
        columns.graph + columns.date + columns.author.unwrap_or(0.) + columns.hash.unwrap_or(0.)
            - match column {
                ResizeColumn::Graph => columns.graph,
                ResizeColumn::Author => columns.author.unwrap_or(0.),
                ResizeColumn::Date => columns.date,
                ResizeColumn::Hash => columns.hash.unwrap_or(0.),
            };
    let max = (panel - gaps - SUMMARY_MIN - others).max(column.min());
    requested.clamp(column.min(), max)
}

/// A saved column width: finite and at least `min`, otherwise `default`.
pub(super) fn clamp_width(width: f32, min: f32, default: f32) -> f32 {
    if width.is_finite() {
        width.max(min)
    } else {
        default
    }
}

/// The graph width clamped to its floor; a value from a broken file falls back
/// to the design default. There is no upper cap.
pub(super) fn clamp_graph_width(graph_width: f32) -> f32 {
    clamp_width(graph_width, GRAPH_MIN, GRAPH_WIDTH_DEFAULT)
}

/// The "fit the graph to its content" width: the graph's current full width
/// plus a little room, never past 420 px and never below the 40 px floor.
pub fn fit_width(graph_width: f32) -> f32 {
    (graph_width + GRAPH_FIT_PAD).clamp(GRAPH_MIN, GRAPH_FIT_MAX)
}

/// How many lanes have their centre past the graph column's right edge, i.e.
/// the `N` of the header's "+N" pill. `column_width` is the effective column
/// width, not the raw user setting (the pane's share may have narrowed it).
pub fn clipped_lanes(geometry: &ColumnGeometry, column_width: f32) -> usize {
    geometry
        .xs
        .iter()
        .filter(|&&x| lane_centre(x) > column_width)
        .count()
}
