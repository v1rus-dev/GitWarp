//! Toolbar geometry: what the bar shows at each window width, and the sizes of the sidebar and details panel.

use std::sync::OnceLock;

use gpui::{SharedString, TextRun, Window};
use ui::metrics::FS_BASE;

use crate::settings::{sidebar_width_limit, Dock, SIDEBAR_WIDTH_MIN};

/// Height of a toolbar tool button.
pub(crate) const TOOL_H: f32 = 28.;

/// What the toolbar shows at a given window width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ToolbarLayout {
    /// Labels on the tool buttons and the segmented view switch.
    pub labels: bool,
    /// The Ctrl K hint inside the search field.
    pub search_kbd: bool,
    /// Widest the repository name may get; `None` hides it.
    pub repo_name: Option<f32>,
    /// Widest the branch name may get; `None` hides it.
    pub branch_name: Option<f32>,
    /// The worktree switcher button is shown.
    pub worktree_button: bool,
    /// Widest the worktree switcher's name may get; `None` hides it.
    pub worktree_name: Option<f32>,
    /// The search field's flex basis.
    pub search_basis: f32,
    /// The search field's minimum width.
    pub search_min: f32,
    /// Gap between the toolbar items.
    pub gap: f32,
    /// Horizontal padding of the bar.
    pub padding: f32,
    /// Horizontal padding of the two switchers and the tool buttons.
    pub item_pad: f32,
}

impl ToolbarLayout {
    fn full() -> Self {
        Self {
            labels: true,
            search_kbd: true,
            repo_name: Some(96.),
            branch_name: Some(96.),
            worktree_button: true,
            worktree_name: Some(96.),
            search_basis: 270.,
            search_min: 150.,
            gap: 6.,
            padding: 12.,
            item_pad: 8.,
        }
    }

    fn compact(self) -> Self {
        Self {
            gap: 4.,
            item_pad: 7.,
            ..self
        }
    }

    /// One more step at the narrowest window: the three view tabs took the
    /// room the search and the gaps kept.
    fn tighter(self) -> Self {
        Self { gap: 3., ..self }
    }
}

/// The toolbar steps, measured against the real text widths of every item.
///
/// The window's client-side frame keeps a 10px shadow band and a 1px border on
/// each side, so a window of `width` has `width - 22` of content. Every item
/// except the search field is `flex-none`, so the search is the only item that
/// can shrink; the steps below keep the worst case (names at their maximum,
/// `Fetch`/`Pull`/`Push`/`Stash`/`History`/`Changes` labelled, the worktree
/// button with its warning dot) inside the bar.
///
/// The labels are dropped from 1460 down: at 1200 a long repository name plus
/// the segmented labels do not fit even with the search at its minimum, which
/// clipped "Changes". The third view tab ("Worktrees") and the worktree
/// switcher button widen the bar, so the steps start higher than with the two
/// switchers alone. Below 740 the worktree button is dropped: Ctrl Alt W still
/// opens the switcher, under the branch switcher then.
///
/// The two labelled steps (1580 and 1460) were tuned to the English labels.
/// `label_extra` is how much wider the labels are in the active language
/// ([`label_extra_width`], 0 for English); both thresholds move up by it, so a
/// longer translation drops its labels earlier instead of clipping them.
pub(super) fn toolbar_layout(width: f32, label_extra: f32) -> ToolbarLayout {
    let full = ToolbarLayout::full();
    if width >= 1580. + label_extra {
        // The design's own 140px cap on the repository and branch names.
        ToolbarLayout {
            repo_name: Some(140.),
            branch_name: Some(140.),
            ..full
        }
    } else if width >= 1460. + label_extra {
        ToolbarLayout {
            worktree_name: Some(64.),
            ..full
        }
    } else if width >= 1080. {
        // Icon-only tools and view switch, so the bar fits at 1200.
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            worktree_name: Some(64.),
            ..full
        }
    } else if width >= 990. {
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            repo_name: Some(64.),
            branch_name: Some(64.),
            worktree_name: Some(64.),
            search_basis: 180.,
            search_min: 120.,
            ..full
        }
    } else if width >= 970. {
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            repo_name: Some(64.),
            branch_name: Some(64.),
            worktree_name: Some(64.),
            search_basis: 96.,
            search_min: 96.,
            ..full
        }
    } else if width >= 900. {
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            repo_name: Some(64.),
            branch_name: Some(64.),
            worktree_name: None,
            search_basis: 96.,
            search_min: 96.,
            ..full
        }
    } else if width >= 810. {
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            repo_name: None,
            branch_name: Some(64.),
            worktree_name: None,
            search_basis: 96.,
            search_min: 96.,
            ..full
        }
        .compact()
    } else if width >= 740. {
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            repo_name: None,
            branch_name: None,
            worktree_name: None,
            search_basis: 96.,
            search_min: 96.,
            ..full
        }
        .compact()
    } else {
        ToolbarLayout {
            labels: false,
            search_kbd: false,
            repo_name: None,
            branch_name: None,
            worktree_button: false,
            worktree_name: None,
            search_basis: 60.,
            search_min: 60.,
            padding: 6.,
            ..full
        }
        .compact()
        .tighter()
    }
}

/// Catalog keys of the labels the toolbar shows while `ToolbarLayout::labels` is on:
/// the four tool buttons and the three view tabs.
pub(super) const TOOLBAR_LABELS: [&str; 7] = [
    "repo.toolbar.fetch",
    "repo.toolbar.pull",
    "repo.toolbar.push",
    "repo.toolbar.stash",
    "repo.toolbar.view_history",
    "repo.toolbar.view_changes",
    "repo.toolbar.view_worktrees",
];

/// How much wider the toolbar labels are in `lang` than in English, given a text
/// `measure`; never negative, so English (and any shorter language) keeps the
/// English steps.
pub(super) fn label_extra_width(lang: &str, measure: impl Fn(&str) -> f32) -> f32 {
    let total = |lang: &str| -> f32 {
        TOOLBAR_LABELS
            .iter()
            .map(|key| measure(&ui::i18n::t_in(lang, key)))
            .sum()
    };
    (total(lang) - total("en")).max(0.)
}

/// [`label_extra_width`] for the active language, measured with the window's text
/// system at the toolbar font.
pub(super) fn toolbar_label_extra(window: &Window) -> f32 {
    // Language and fonts are fixed for the process, so measure once; English needs no
    // measuring (the extra is 0 by definition).
    static EXTRA: OnceLock<f32> = OnceLock::new();
    if ui::i18n::language() == "en" {
        return 0.;
    }
    *EXTRA.get_or_init(|| measure_label_extra(window))
}

fn measure_label_extra(window: &Window) -> f32 {
    let font = ui::fonts::ui_font();
    label_extra_width(ui::i18n::language(), |text| {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        f32::from(
            window
                .text_system()
                .shape_line(SharedString::from(text.to_owned()), FS_BASE, &[run], None)
                .width,
        )
    })
}

/// Where the details dock sits: the stored choice, else by window width.
pub(super) fn resolve_dock(setting: Option<Dock>, width: f32) -> Dock {
    setting.unwrap_or(if width >= 1400. {
        Dock::Right
    } else {
        Dock::Bottom
    })
}

/// The default size of the details panel for a dock.
pub(super) fn dock_default(dock: Dock) -> f32 {
    match dock {
        Dock::Bottom => 340.,
        Dock::Right => 640.,
    }
}

/// The smallest and largest size of the details panel for a dock.
pub(super) fn dock_bounds(dock: Dock) -> (f32, f32) {
    match dock {
        Dock::Bottom => (220., 560.),
        Dock::Right => (220., 900.),
    }
}

/// Clamps a stored size to the current dock's range.
pub(super) fn clamp_details(size: f32, dock: Dock) -> f32 {
    let (min, max) = dock_bounds(dock);
    if size.is_finite() {
        size.clamp(min, max)
    } else {
        dock_default(dock)
    }
}

/// A right-docked details panel never takes more than this share of the space
/// right of the sidebar.
const DETAILS_MAX_SHARE: f32 = 0.5;

/// The widest a right-docked details panel may render: half of the space right
/// of the sidebar, within the panel's own 220–900 range.
///
/// `sidebar_width` is the width the sidebar actually renders at (0 while it is
/// collapsed).
pub(super) fn details_width_limit(window_width: f32, sidebar_width: f32) -> f32 {
    let (min, max) = dock_bounds(Dock::Right);
    (DETAILS_MAX_SHARE * (window_width - sidebar_width)).clamp(min, max)
}

/// The width a right-docked details panel renders at: its stored size, capped
/// by [`details_width_limit`] and never below its 220 px minimum.
///
/// The stored size is not rewritten; only the rendered width shrinks.
pub(super) fn effective_details_width(stored: f32, window_width: f32, sidebar_width: f32) -> f32 {
    clamp_details(stored, Dock::Right).min(details_width_limit(window_width, sidebar_width))
}

/// The tallest a bottom-docked details panel may render: half of the window
/// height (the same share the right dock gets of the width), within the panel's
/// own 220–560 range, so History keeps its rows in a short window.
pub(super) fn details_height_limit(window_height: f32) -> f32 {
    let (min, max) = dock_bounds(Dock::Bottom);
    (DETAILS_MAX_SHARE * window_height).clamp(min, max)
}

/// The height a bottom-docked details panel renders at: its stored size,
/// capped by [`details_height_limit`] and never below its 220 px minimum.
///
/// The stored size is not rewritten; only the rendered height shrinks.
pub(super) fn effective_details_height(stored: f32, window_height: f32) -> f32 {
    clamp_details(stored, Dock::Bottom).min(details_height_limit(window_height))
}

/// The width the sidebar renders at: its stored width, capped to half the
/// visible area and never below its own 160 px minimum.
///
/// The stored width is kept as saved; only the rendered width shrinks.
pub(super) fn effective_sidebar_width(stored: f32, window_width: f32) -> f32 {
    stored.clamp(SIDEBAR_WIDTH_MIN, sidebar_width_limit(window_width))
}
