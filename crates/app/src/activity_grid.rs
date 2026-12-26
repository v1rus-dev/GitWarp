//! The Activity heatmap as a view of its own.
//!
//! The window redraws on every hover, scroll and key press, and the grid has
//! 371 cells, so it lives in an entity GPUI can embed cached: it is built again
//! only when its inputs changed or when the grid itself was touched.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{div, Context, IntoElement, Render, WeakEntity, Window};

use ui::Heatmap;

use crate::activity_strip::{ActivityStrip, WEEKS};

/// What the heatmap is drawn from.
pub(crate) struct GridInputs {
    pub(crate) end_day: i32,
    /// Compared by pointer: a new count is always a new map.
    pub(crate) counts: Rc<HashMap<i32, u32>>,
    pub(crate) thresholds: [u32; 4],
    pub(crate) loading: bool,
    pub(crate) pending_from: Option<i32>,
    /// The filtered day; `None` while no filter is on.
    pub(crate) selected: Option<i32>,
}

impl PartialEq for GridInputs {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.counts, &other.counts)
            && self.end_day == other.end_day
            && self.thresholds == other.thresholds
            && self.loading == other.loading
            && self.pending_from == other.pending_from
            && self.selected == other.selected
    }
}

pub(crate) struct ActivityGrid {
    shown: Option<GridInputs>,
    /// Weak: the strip owns this one.
    strip: WeakEntity<ActivityStrip>,
    /// Times the grid was really built, for tests.
    #[cfg(test)]
    pub(crate) builds: usize,
}

impl ActivityGrid {
    pub(crate) fn new(strip: WeakEntity<ActivityStrip>) -> Self {
        Self {
            shown: None,
            strip,
            #[cfg(test)]
            builds: 0,
        }
    }

    /// Takes the inputs to draw and says whether they differ from the held
    /// ones.
    ///
    /// The strip calls this while it renders, and GPUI drops a notify made
    /// during a draw, so notifying here would leave the old grid on screen. On
    /// `true` the caller must embed this view uncached in the same frame
    /// instead.
    #[must_use]
    pub(crate) fn show(&mut self, inputs: GridInputs) -> bool {
        if self.shown.as_ref() == Some(&inputs) {
            return false;
        }
        self.shown = Some(inputs);
        true
    }
}

impl Render for ActivityGrid {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.builds += 1;
        }
        let Some(inputs) = &self.shown else {
            return div().into_any_element();
        };
        let counts = inputs.counts.clone();
        let thresholds = inputs.thresholds;
        let strip = self.strip.clone();
        let mut heatmap = Heatmap::new("activity-heatmap", inputs.end_day, WEEKS, move |day| {
            let count = counts.get(&day).copied().unwrap_or(0);
            (count, git_core::level(count, &thresholds))
        })
        .selected(inputs.selected)
        .loading(inputs.loading)
        .pending_from(inputs.pending_from)
        .on_select(move |day, _, cx| {
            strip.update(cx, |strip, cx| strip.pick_day(day, cx)).ok();
        });
        if inputs.selected.is_some() {
            // Esc in the grid drops the filter; without one the grid lets it
            // travel on.
            let strip = self.strip.clone();
            heatmap = heatmap.on_clear(move |_, cx| {
                strip.update(cx, |strip, cx| strip.clear_filter(cx)).ok();
            });
        }
        heatmap.into_any_element()
    }
}
