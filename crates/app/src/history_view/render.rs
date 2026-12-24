//! What the history pane draws: the header, the rows, the states that replace
//! them, and the text and skeleton helpers.

use gpui::prelude::*;
use gpui::{
    canvas, div, px, uniform_list, AnyElement, ClickEvent, ClipboardItem, ContentMask, Context,
    Div, DragMoveEvent, EmptyView, FontWeight, IntoElement, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, SharedString, StyledText, TextRun, TextStyle, Window,
};

use git_core::Oid;
use ui::actions::{Cancel, SelectFirst, SelectLast, SelectNext, SelectPrev};
use ui::focus::{self, RingOffset};
use ui::metrics::{FONT_MONO, FONT_UI, FS_BASE, FS_SM, FS_XS, R_MD, R_SM};
use ui::theme::ThemeColors;
use ui::{
    ActiveTheme, Avatar, Button, ButtonSize, CiGlyph, EmptyState, Icon, IconName, ListRow, PrBadge,
    Progress, RefBadge, RefKind, Scrollbar, SelectableText, Skeleton, Spinner, ToastKind, Tooltip,
};

use crate::format::{format_count, relative_time, unix_now};
use crate::graph_paint::{overdraw_mask_bounds, paint_row};
use crate::history_state::{
    percent_text, progress_fraction, skeleton_percent, source_label, Failure, LoadState,
    SkeletonColumn,
};
use crate::hosting_status::ci_label;
use crate::theme;
use crate::workspace::OpenGitSettings;

use super::columns::{
    badge_overflow, clamp_column_width, clipped_lanes, columns, measure_badge, pr_badge_of,
    remote_suffix, summary_width, BadgeFit, Columns, ResizeColumn, BADGE_GAP, BADGE_LABEL_MAX,
    COL_GAP, FORK_ROW_OPACITY, PAD_LEFT, PAD_RIGHT, PR_BADGE_WIDTH, SIDE_MARGIN, SKELETON_ROWS,
    SKELETON_SUMMARY_REF,
};
use super::row_menu::badge_row;
use super::{
    CopyCommitHash, CreateBranchHere, DayState, GripDrag, GripDragPayload, HistoryView, Item,
    NextCommit, OpenRowMenu, PageDownCommits, PageUpCommits, PrevCommit, STARTER_GITIGNORE,
};

impl HistoryView {
    /// The graph header cell: the label, the "+N" clipped-lanes pill, the
    /// resize grip and the right-click menu.
    fn render_graph_header(
        &self,
        columns: Columns,
        pane_width: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors;
        let accent = colors.accent;
        let clipped = clipped_lanes(self.geometry(), columns.graph);

        let mut cell = div()
            .id("history-graph-header")
            .w(px(columns.graph))
            .flex_none()
            .h_full()
            .relative()
            .flex()
            .items_center()
            .gap(px(6.))
            .debug_selector(|| "history-graph-header".to_string())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, event: &MouseDownEvent, window, cx| {
                    view.open_graph_menu(event.position, window, cx);
                }),
            )
            .child(ui::t!("history.header.graph"));
        if clipped > 0 {
            cell = cell.child(
                div()
                    .id("history-graph-clipped")
                    .flex_none()
                    .px(px(6.))
                    .rounded(px(8.))
                    .bg(colors.accent_soft)
                    .text_size(FS_XS)
                    .font_weight(FontWeight::BOLD)
                    .text_color(accent)
                    .cursor_pointer()
                    .tooltip(Tooltip::text(ui::i18n::t_count(
                        "history.header.lanes_clipped",
                        clipped as u64,
                        &[],
                    )))
                    .on_click(cx.listener(|view, _, _, cx| view.fit_graph(cx)))
                    .child(format!("+{clipped}")),
            );
        }

        cell.child(self.render_grip(ResizeColumn::Graph, pane_width, cx))
    }

    /// One column boundary's resize grip. The graph's grip sits on its right
    /// edge; every other column's grip sits on its left edge and resizes that
    /// column.
    fn render_grip(
        &self,
        column: ResizeColumn,
        pane_width: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors;
        let accent = colors.accent;
        let dragging = self
            .grip_drag
            .as_ref()
            .is_some_and(|drag| drag.dragging && drag.column == column);
        let left_edge = column != ResizeColumn::Graph;

        div()
            .id(column.id())
            .absolute()
            .when(left_edge, |this| this.left(px(-8.)))
            .when(!left_edge, |this| this.right(px(-8.)))
            .top(px(3.))
            .bottom(px(3.))
            .w(px(7.))
            .rounded(px(2.))
            .cursor_ew_resize()
            .hover(move |style| style.bg(accent.opacity(0.7)))
            .when(dragging, |this| this.bg(accent.opacity(0.7)))
            // A resting 1px divider, so the grip is visible before hover.
            .when(!dragging, |this| {
                this.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(3.))
                        .w(px(1.))
                        .bg(colors.border_strong),
                )
            })
            .tooltip(Tooltip::text(ui::t!("history.header.grip_tooltip")))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    if event.click_count >= 2 {
                        view.reset_column_width(column, cx);
                    } else {
                        view.grip_drag = Some(GripDrag {
                            column,
                            start_x: f32::from(event.position.x),
                            start_width: view.column_width(column),
                            pane_width,
                            dragging: false,
                        });
                    }
                }),
            )
            .on_drag(GripDragPayload, |_, _, _, cx| cx.new(|_| EmptyView))
            .on_drag_move(
                cx.listener(|view, event: &DragMoveEvent<GripDragPayload>, _, cx| {
                    let Some(drag) = &view.grip_drag else {
                        return;
                    };
                    let (column, start_x, start_width, pane_width) =
                        (drag.column, drag.start_x, drag.start_width, drag.pane_width);
                    let dx = f32::from(event.event.position.x) - start_x;
                    if let Some(drag) = &mut view.grip_drag {
                        drag.dragging = true;
                    }
                    let requested = start_width + column.drag_sign() * dx;
                    let width = clamp_column_width(column, requested, pane_width, view.columns);
                    if view.column_width(column) != width {
                        view.set_column_width(column, width);
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| view.finish_grip_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| view.finish_grip_drag(cx)),
            )
    }

    fn render_header(
        &self,
        columns: Columns,
        pane_width: f32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let colors = cx.theme().colors;
        // A 6px gutter around the header, so it lines up with the rows.
        let mut head = div()
            .w_full()
            .h(cx.theme().row_height)
            .pl(px(PAD_LEFT))
            .pr(px(PAD_RIGHT))
            .flex()
            .items_center()
            .gap(px(COL_GAP))
            .bg(colors.bg)
            .border_b_1()
            .border_color(colors.border)
            .text_size(FS_SM)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.muted)
            .child(self.render_graph_header(columns, pane_width, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(ui::t!("history.header.summary")),
            );
        if let Some(author) = columns.author {
            head = head.child(
                div()
                    .relative()
                    .w(px(author))
                    .flex_none()
                    .child(ui::t!("history.header.author"))
                    .child(self.render_grip(ResizeColumn::Author, pane_width, cx)),
            );
        }
        head = head.child(
            div()
                .relative()
                .w(px(columns.date))
                .flex_none()
                .child(ui::t!("history.header.date"))
                .child(self.render_grip(ResizeColumn::Date, pane_width, cx)),
        );
        if let Some(hash) = columns.hash {
            head = head.child(
                div()
                    .relative()
                    .w(px(hash))
                    .flex_none()
                    .child(ui::t!("history.header.hash"))
                    .child(self.render_grip(ResizeColumn::Hash, pane_width, cx)),
            );
        }
        div().w_full().px(px(SIDE_MARGIN)).child(head)
    }

    /// The accent-soft bar under the header while the branch filter is on.
    fn render_branch_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let colors = cx.theme().colors;
        let rows = self.branch_rows.as_ref()?;
        let ready = matches!(rows.state, DayState::Ready);
        let commits = rows.items.len();
        let merges = rows.merged_from.len();
        let counts = if !ready {
            "…".to_owned()
        } else if merges > 0 {
            ui::t!(
                "history.branch_bar.with_merges",
                commits = ui::i18n::t_count("history.branch_bar.commits", commits as u64, &[]),
                merges = ui::i18n::t_count("history.branch_bar.merges", merges as u64, &[])
            )
            .to_string()
        } else {
            ui::i18n::t_count("history.branch_bar.commits", commits as u64, &[]).to_string()
        };
        let into = rows.merged_into.as_ref().map(|(oid, main)| {
            let hash = short_hash(oid);
            let oid = *oid;
            Button::new("branch-filter-into")
                .size(ButtonSize::Small)
                .label(ui::t!(
                    "history.branch_bar.merged_into",
                    main = main,
                    hash = hash
                ))
                .tooltip(ui::t!("history.branch_bar.select_merge", hash = hash))
                .on_click(cx.listener(move |view, _, _, cx| {
                    // Back to the whole history, on that merge.
                    view.set_branch_filter(None, cx);
                    view.reveal_commit(oid, cx);
                }))
        });
        Some(
            div()
                .id("history-branch-filter")
                .w_full()
                .min_h(px(32.))
                .flex_none()
                .py(px(4.))
                .pl(px(8.))
                .pr(px(12.))
                .flex()
                .items_center()
                .gap(px(12.))
                .bg(colors.accent_soft)
                .border_b_1()
                .border_color(colors.border)
                .text_size(FS_SM)
                .text_color(colors.text)
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_color(colors.muted)
                        .child(
                            Icon::new(IconName::Branch)
                                .size(px(13.))
                                .color(colors.muted),
                        )
                        .child(div().min_w_0().flex().items_center().children(
                            ui::i18n::pieces_children(
                                ui::i18n::t_pieces(
                                    "history.branch_bar.commits_of",
                                    &[],
                                    &["branch"],
                                ),
                                vec![div()
                                .id("history-branch-filter-name")
                                .min_w_0()
                                // The design caps the name at 40ch.
                                .max_w(px(320.))
                                .truncate()
                                .font_weight(FontWeight::BOLD)
                                .text_color(colors.text)
                                .tooltip(Tooltip::text(rows.branch.clone()))
                                .child(rows.branch.clone())
                                .into_any_element()],
                            ),
                        )),
                )
                .child(div().flex_none().text_color(colors.muted).child(counts))
                .children(into)
                .child(div().flex_1())
                .child(
                    Button::new("branch-filter-clear")
                        .size(ButtonSize::Small)
                        .icon(IconName::X)
                        .label(ui::t!("history.branch_bar.show_all"))
                        .on_click(cx.listener(|view, _, _, cx| view.set_branch_filter(None, cx))),
                ),
        )
    }

    /// The one-line load bar under the header.
    fn render_load_bar(&self, loaded: u64, total: Option<u64>, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let progress = match progress_fraction(loaded, total) {
            Some(value) => Progress::new("history-progress", value).fill(),
            None => Progress::new("history-progress", 0.).indeterminate().fill(),
        };
        // The folded lanes are part of the history's own progress line: say
        // how many the graph is hiding while the rows stream in.
        let loading_text = ui::i18n::t_count(
            "history.load.loading",
            loaded,
            &[("n", &format_count(loaded as usize))],
        );
        let loading_text = if self.collapse && self.geometry().folded_count > 0 {
            ui::t!(
                "history.load.with_folded",
                loading = loading_text,
                folded = ui::i18n::t_count(
                    "history.load.lanes_folded",
                    self.geometry.folded_count as u64,
                    &[]
                )
            )
        } else {
            loading_text
        };
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .bg(colors.surface)
            .border_b_1()
            .border_color(colors.border)
            .text_size(FS_SM)
            .child(Spinner::new("history-spinner", px(14.)))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::BOLD)
                    .text_color(colors.text)
                    .child(loading_text),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .child(progress),
            )
            .when_some(percent_text(loaded, total), |this, percent| {
                this.child(div().flex_none().text_color(colors.muted).child(percent))
            })
            .child(
                Button::new("history-cancel")
                    .label(ui::t!("history.load.cancel"))
                    .size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
    }

    /// Ten placeholder rows while the first page of history is on its way.
    fn render_skeletons(&self, columns: Columns, cx: &Context<Self>) -> Div {
        let colors = cx.theme().colors;
        div()
            .w_full()
            .flex()
            .flex_col()
            .children((0..SKELETON_ROWS).map(|index| {
                let mut row = div()
                    .w_full()
                    .h(cx.theme().row_height)
                    .pl(px(PAD_LEFT))
                    .pr(px(PAD_RIGHT))
                    .flex()
                    .items_center()
                    .gap(px(COL_GAP))
                    .child(graph_skeleton(px(columns.graph), colors))
                    // The summary bar is a percentage of a fixed reference
                    // width; clip it so a narrow pane's bar cannot run into
                    // the author column.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(Skeleton::new(
                                format!("history-skeleton-summary-{index}"),
                                skeleton_width(SkeletonColumn::Summary, index, columns),
                            )),
                    );
                if let Some(author) = columns.author {
                    row = row.child(div().w(px(author)).flex_none().child(Skeleton::new(
                        format!("history-skeleton-author-{index}"),
                        skeleton_width(SkeletonColumn::Author, index, columns),
                    )));
                }
                row = row.child(div().w(px(columns.date)).flex_none().child(Skeleton::new(
                    format!("history-skeleton-date-{index}"),
                    skeleton_width(SkeletonColumn::Date, index, columns),
                )));
                if let Some(hash) = columns.hash {
                    row = row.child(div().w(px(hash)).flex_none().child(Skeleton::new(
                        format!("history-skeleton-hash-{index}"),
                        skeleton_width(SkeletonColumn::Hash, index, columns),
                    )));
                }
                div().w_full().px(px(SIDE_MARGIN)).child(row)
            }))
    }

    fn render_rows(
        &mut self,
        range: std::ops::Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<impl IntoElement> {
        let colors = cx.theme().colors;
        let ui_theme = cx.theme().clone();
        let row_height = cx.theme().row_height;
        let row_font = cx.theme().ui_font_size - px(1.);
        // Only the values the rows read: cloning `Settings` per frame is
        // wasted work.
        let (graph_colored, graph_line_width, date_format) = {
            let fallback;
            let settings = match cx.try_global::<crate::AppSettings>() {
                Some(state) => &state.settings,
                None => {
                    fallback = crate::settings::Settings::default();
                    &fallback
                }
            };
            (
                settings.graph_colored,
                settings.graph_line_width,
                settings.date_format,
            )
        };
        let columns = self.columns;
        let geometry = self.geometry().clone();
        let hovered = self.hovered;
        let head = self.head_oid();
        let selected_index = self.selected;
        // The row states follow the table in the design: a selected row is
        // `selection` only while the list itself has focus, and the keyboard
        // ring appears only for a keyboard-modality focus.
        let list_focused = self.focus.is_focused(window);
        let ring_visible = focus::focus_visible(&self.focus, window, cx);
        let now = unix_now();
        let summary_width = self.summary_width;
        let items: &[Item] = match (&self.day_rows, &self.branch_rows) {
            (Some(day), _) => &day.items,
            (None, Some(branch)) => &branch.items,
            (None, None) => &self.items,
        };
        let branch_rows = self
            .branch_rows
            .as_ref()
            .filter(|_| self.day_rows.is_none());
        // The shell asks for the checks of what is actually on screen; a fast
        // scroll only reports where it stopped.
        let visible = self.visible_commits(items, range.clone());
        if visible != self.visible_oids {
            self.visible_oids = visible;
            cx.defer_in(window, |view, _, cx| view.schedule_visible_rows(cx));
        }
        let badges = &self.badges;
        let hosting = self.hosting.clone();
        let badge_widths = &mut self.badge_widths;
        let search_matches = &self.search_matches;
        range
            .map(|ix| {
                let item = &items[ix];
                let row = item.row.clone();
                let selected = selected_index == Some(ix);
                let is_hovered = hovered == Some(ix) && !selected;
                let c = &item.commit;
                let fields = search_matches
                    .binary_search_by_key(&ix, |found| found.row)
                    .ok()
                    .map(|position| &search_matches[position].fields);
                let background = if selected {
                    if list_focused {
                        colors.selection
                    } else {
                        colors.selection_inactive
                    }
                } else if is_hovered {
                    colors.hover
                } else {
                    colors.bg
                };
                let summary_color = if selected && list_focused {
                    colors.selection_fg
                } else {
                    colors.text
                };
                let secondary = ListRow::secondary_color(colors, selected, list_focused);
                let is_head = head == Some(c.id);
                // Branch filter: the fork-point row, and the branch a merge
                // row brought in (its stub and "from {x}" chip).
                let is_fork = branch_rows.is_some_and(|rows| rows.fork == Some(c.id));
                let merged_from = branch_rows.and_then(|rows| rows.merged_from.get(&c.id));
                let stub = merged_from.is_some();
                let row_theme = ui_theme.clone();
                let row_geometry = geometry.clone();
                let summary_ranges = fields.map(|f| f.summary.as_slice()).unwrap_or(&[]);
                let author_ranges = fields.map(|f| f.author_name.as_slice()).unwrap_or(&[]);

                // The 6px gutter lives on the wrapper: a uniform_list lays
                // each item out with a definite width and does not stretch it,
                // so margins on the row itself would overflow.
                let mut row_div = div()
                    .id(ix)
                    .relative()
                    .h(row_height)
                    .w_full()
                    .pl(px(PAD_LEFT))
                    .pr(px(PAD_RIGHT))
                    .flex()
                    .items_center()
                    .gap(px(COL_GAP))
                    .text_size(row_font)
                    .rounded(R_MD)
                    .debug_selector(move || format!("history-row-{ix}"))
                    .when(is_fork, |row| row.opacity(FORK_ROW_OPACITY))
                    .bg(background)
                    .on_hover(cx.listener(move |view, entered: &bool, _, cx| {
                        // A leave only clears the row it belongs to: the next
                        // row's enter may already have run.
                        let next = if *entered {
                            Some(ix)
                        } else if view.hovered == Some(ix) {
                            None
                        } else {
                            view.hovered
                        };
                        if view.hovered != next {
                            view.hovered = next;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                        // Clicking focuses the list and selects the row; the
                        // ring stays hidden because the modality is the mouse.
                        let focus = view.focus.clone();
                        window.focus(&focus, cx);
                        view.select_row(ix, cx);
                        // A double click checks the row's branch out, or the
                        // commit itself when the row has no local branch.
                        if event.click_count() >= 2 {
                            view.checkout_row(ix, window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                            let focus = view.focus.clone();
                            window.focus(&focus, cx);
                            view.select_row(ix, cx);
                            view.open_row_menu(ix, event.position, false, window, cx);
                            // Keep the menu that just took focus.
                            window.prevent_default();
                        }),
                    )
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                // Clip to the graph column so lanes past its
                                // edge are cut instead of drawn over Summary.
                                // The mask is 1 px taller at top and bottom so
                                // the lanes' vertical overdraw survives.
                                let mask = ContentMask {
                                    bounds: overdraw_mask_bounds(bounds),
                                };
                                window.with_content_mask(Some(mask), |window| {
                                    paint_row(
                                        &row,
                                        ix,
                                        bounds,
                                        background,
                                        &row_geometry,
                                        is_head,
                                        stub,
                                        &row_theme,
                                        graph_colored,
                                        px(f32::from(graph_line_width)),
                                        window,
                                    )
                                })
                            },
                        )
                        .w(px(columns.graph))
                        .h_full()
                        .flex_none(),
                    );

                // The summary cell: ref badges (fixed size) first, then the
                // summary text, which takes the room that is left.
                let specs = badges.get(&c.id).map(Vec::as_slice).unwrap_or(&[]);
                let fit = if specs.is_empty() {
                    BadgeFit {
                        shown: 0,
                        collapsed: false,
                    }
                } else {
                    let widths: Vec<f32> = specs
                        .iter()
                        .map(|spec| {
                            let suffix = remote_suffix(&spec.remotes);
                            let width = f32::from(measure_badge(
                                window,
                                &spec.label,
                                spec.kind,
                                suffix.as_ref(),
                                badge_widths,
                            ));
                            // A branch with a pull request also carries its badge.
                            match pr_badge_of(&hosting, spec) {
                                Some(_) => width + PR_BADGE_WIDTH + BADGE_GAP,
                                None => width,
                            }
                        })
                        .collect();
                    // The most hidden badges the "+N" label can stand for.
                    let plus = SharedString::from(format!("+{}", specs.len()));
                    let plus_width = f32::from(measure_badge(
                        window,
                        &plus,
                        RefKind::Overflow,
                        None,
                        badge_widths,
                    ));
                    // The "from {x}" chip is not a ref of the row but takes
                    // room beside the badges.
                    let chip_width = merged_from.map_or(0., |name| {
                        let label = ui::t!("history.badge.from", name = name);
                        f32::from(measure_badge(
                            window,
                            &label,
                            RefKind::Local,
                            None,
                            badge_widths,
                        )) + BADGE_GAP
                    });
                    badge_overflow(&widths, summary_width - chip_width, BADGE_GAP, plus_width)
                };

                let mut summary = div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(BADGE_GAP));
                for (index, spec) in specs.iter().take(fit.shown).enumerate() {
                    // The wrapper takes the right-click: `RefBadge` has no
                    // mouse hooks, and the row's own menu must not also open.
                    let menu_spec = spec.clone();
                    summary = summary.child(
                        div()
                            .id(format!("history-badge-menu-{ix}-{index}"))
                            .flex_none()
                            .flex()
                            .items_center()
                            .debug_selector(|| format!("history-badge-menu-{ix}-{index}"))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                                    if badge_row(&menu_spec).is_none() {
                                        return;
                                    }
                                    cx.stop_propagation();
                                    let focus = view.focus.clone();
                                    window.focus(&focus, cx);
                                    view.select_row(ix, cx);
                                    view.open_badge_menu(&menu_spec, event.position, window, cx);
                                    // Keep the menu that just took focus.
                                    window.prevent_default();
                                }),
                            )
                            .child({
                                let mut badge = RefBadge::new(
                                    format!("history-badge-{ix}-{index}"),
                                    spec.label.clone(),
                                )
                                .kind(spec.kind)
                                .max_label_width(px(BADGE_LABEL_MAX))
                                .tooltip(spec.tooltip.clone());
                                if let Some(suffix) = remote_suffix(&spec.remotes) {
                                    badge = badge.remote_suffix(suffix);
                                }
                                badge
                            }),
                    );
                    if let Some((branch, badge)) = pr_badge_of(&hosting, spec) {
                        let branch = branch.to_owned();
                        summary = summary.child(
                            PrBadge::new(
                                format!("history-pr-{ix}-{index}"),
                                badge.state,
                                badge.text.clone(),
                            )
                            .review(badge.review)
                            .tooltip(badge.tooltip.clone())
                            .on_click(cx.listener(
                                move |view, event: &ClickEvent, window, cx| {
                                    let focus = view.focus.clone();
                                    window.focus(&focus, cx);
                                    view.select_row(ix, cx);
                                    if let Some(handler) = view.pr_click.clone() {
                                        handler(branch.clone(), event.position(), window, cx);
                                    }
                                },
                            )),
                        );
                    }
                }
                if fit.collapsed {
                    let hidden = specs[fit.shown..]
                        .iter()
                        .map(|spec| spec.tooltip.as_ref())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let count = specs.len() - fit.shown;
                    summary = summary.child(
                        RefBadge::new(format!("history-badge-{ix}-more"), format!("+{count}"))
                            .kind(RefKind::Overflow)
                            .tooltip(hidden),
                    );
                }
                if let Some(name) = merged_from {
                    let target = name.clone();
                    summary = summary.child(
                        RefBadge::new(
                            format!("history-from-{ix}"),
                            ui::t!("history.badge.from", name = name),
                        )
                        .dashed()
                        .max_label_width(px(BADGE_LABEL_MAX))
                        .tooltip(ui::t!("history.badge.from_tooltip", name = name))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            // The row's own click must not also select a
                            // row of the list that is about to change.
                            cx.stop_propagation();
                            view.set_branch_filter(Some(target.clone()), cx);
                        })),
                    );
                }
                if let Some(state) = hosting.ci.get(&c.id) {
                    summary = summary.child(
                        CiGlyph::new(format!("history-ci-{ix}"), *state).tooltip(ci_label(*state)),
                    );
                }
                row_div = row_div.child(
                    summary
                        .child({
                            let mut cell = div()
                                .id(format!("history-summary-{ix}"))
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(FS_BASE)
                                .text_color(summary_color)
                                .when(is_head, |text| text.font_weight(FontWeight::BOLD))
                                .tooltip(Tooltip::text(c.summary.clone()));
                            // Only a matching cell pays for styled runs; the plain
                            // path keeps the cheap shared string.
                            cell = if summary_ranges.is_empty() {
                                cell.child(c.summary.clone())
                            } else {
                                let style = TextStyle {
                                    color: summary_color,
                                    font_family: FONT_UI.into(),
                                    font_size: FS_BASE.into(),
                                    font_weight: if is_head {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::NORMAL
                                    },
                                    ..TextStyle::default()
                                };
                                cell.child(highlighted_text(
                                    &c.summary,
                                    summary_ranges,
                                    &style,
                                    colors.accent_soft,
                                ))
                            };
                            cell
                        })
                        .when(is_fork, |summary| summary.child(fork_note(colors))),
                );
                if let Some(author) = columns.author {
                    row_div = row_div.child(
                        div()
                            .id(format!("history-author-{ix}"))
                            .w(px(author))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(BADGE_GAP))
                            .text_color(secondary)
                            .tooltip(Tooltip::text(c.author_name.clone()))
                            .child(
                                Avatar::new(c.author_email.clone(), px(16.))
                                    .name(c.author_name.clone()),
                            )
                            .child({
                                let mut cell = div().flex_1().min_w_0().truncate();
                                cell = if author_ranges.is_empty() {
                                    cell.child(c.author_name.clone())
                                } else {
                                    let style = TextStyle {
                                        color: secondary,
                                        font_family: FONT_UI.into(),
                                        font_size: FS_SM.into(),
                                        ..TextStyle::default()
                                    };
                                    cell.child(highlighted_text(
                                        &c.author_name,
                                        author_ranges,
                                        &style,
                                        colors.accent_soft,
                                    ))
                                };
                                cell
                            }),
                    );
                }
                row_div = row_div.child(
                    div()
                        .id(format!("history-date-{ix}"))
                        .w(px(columns.date))
                        .flex_none()
                        .truncate()
                        .text_color(secondary)
                        .tooltip(Tooltip::text(format_time_tooltip(c.author_time)))
                        .child(match date_format {
                            crate::settings::DateFormat::Relative => {
                                relative_time(now, c.author_time.max(0) as u64)
                            }
                            crate::settings::DateFormat::Absolute => {
                                crate::format::absolute_time(c.author_time)
                            }
                        }),
                );
                if let Some(hash) = columns.hash {
                    let short = short_hash(&c.id);
                    // The hash field only matches at the start of the full
                    // hash, so the highlight covers the visible prefix.
                    let hash_ranges = fields
                        .and_then(|fields| fields.hash.as_ref())
                        .map(|range| 0..range.end.min(short.len()))
                        .filter(|range| !range.is_empty())
                        .into_iter()
                        .collect::<Vec<_>>();
                    row_div = row_div.child({
                        let mut cell = div()
                            .w(px(hash))
                            .flex_none()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_color(secondary);
                        cell = if hash_ranges.is_empty() {
                            cell.child(short.clone())
                        } else {
                            let style = TextStyle {
                                color: secondary,
                                font_family: FONT_MONO.into(),
                                font_size: FS_SM.into(),
                                ..TextStyle::default()
                            };
                            cell.child(highlighted_text(
                                &short,
                                &hash_ranges,
                                &style,
                                colors.accent_soft,
                            ))
                        };
                        cell
                    });
                }
                if ring_visible && selected {
                    row_div = row_div.child(focus::focus_ring(RingOffset::Inset2, R_MD, cx));
                }
                div().w_full().px(px(SIDE_MARGIN)).child(row_div)
            })
            .collect()
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let list = uniform_list(
            "history",
            self.rows().len(),
            cx.processor(|view, range, window, cx| view.render_rows(range, window, cx)),
        )
        .track_scroll(&self.scroll)
        .track_focus(&self.focus)
        .key_context("history-list")
        .flex_1()
        .min_h_0()
        .w_full()
        // The kit's arrow / Home / End actions are bound globally; the list
        // handles them only while its own focus handle is the focused one.
        .on_action(cx.listener(|view, _: &SelectNext, _, cx| view.step_selection(1, cx)))
        .on_action(cx.listener(|view, _: &SelectPrev, _, cx| view.step_selection(-1, cx)))
        .on_action(cx.listener(|view, _: &SelectFirst, _, cx| view.jump_selection(0, cx)))
        .on_action(cx.listener(|view, _: &SelectLast, _, cx| view.jump_selection(usize::MAX, cx)))
        .on_action(cx.listener(|view, _: &NextCommit, _, cx| view.step_selection(1, cx)))
        .on_action(cx.listener(|view, _: &PrevCommit, _, cx| view.step_selection(-1, cx)))
        .on_action(cx.listener(|view, _: &PageDownCommits, _, cx| view.page_selection(true, cx)))
        .on_action(cx.listener(|view, _: &PageUpCommits, _, cx| view.page_selection(false, cx)))
        .on_action(cx.listener(|view, _: &CopyCommitHash, _, cx| view.copy_selected_hash(cx)))
        .on_action(cx.listener(|view, _: &OpenRowMenu, window, cx| {
            view.open_selected_row_menu(window, cx);
        }))
        .on_action(cx.listener(|view, _: &CreateBranchHere, window, cx| {
            view.create_branch_selected(window, cx);
        }));

        // The scrollbar overlays the rows rather than sitting beside them: an
        // in-flow 10px track would steal width from the columns and push the
        // Hash column out of line with the header above (which spans the full
        // pane). As an absolute overlay the table stays aligned; the opaque
        // track keeps row text from showing through beside the thumb.
        let bg = cx.theme().colors.bg;
        let scrollbar = div().absolute().top_0().bottom_0().right_0();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(list)
            .child(
                scrollbar
                    .child(Scrollbar::uniform("history-bar", self.scroll.clone()).background(bg)),
            )
            .into_any_element()
    }

    fn render_body(&mut self, columns: Columns, cx: &mut Context<Self>) -> AnyElement {
        // The state is small and cloned so the render helpers can take `&mut
        // self` for their click listeners.
        if let Some(day) = &self.day_rows {
            return match &day.state {
                DayState::Loading => self.render_skeletons(columns, cx).into_any_element(),
                DayState::Failed(message) => {
                    let message = SharedString::from(message.clone());
                    let actions = div().flex().gap(px(8.)).child(
                        Button::primary("empty-day-retry")
                            .label(ui::t!("history.action.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    );
                    centred(
                        EmptyState::new(ui::t!("history.empty.day_failed"))
                            .icon(IconName::Warn)
                            .icon_color(cx.theme().colors.warning)
                            .text(message)
                            .actions(actions),
                    )
                }
                DayState::Ready if day.items.is_empty() => centred(
                    EmptyState::new(ui::t!("history.empty.day_none"))
                        .icon(IconName::Git)
                        .icon_color(cx.theme().colors.muted),
                ),
                DayState::Ready => self.render_list(cx),
            };
        }
        if let Some(branch) = &self.branch_rows {
            let name = SharedString::from(branch.branch.clone());
            return match &branch.state {
                DayState::Loading => self.render_skeletons(columns, cx).into_any_element(),
                DayState::Failed(message) => {
                    let message = SharedString::from(message.clone());
                    let actions = div().flex().gap(px(8.)).child(
                        Button::primary("empty-branch-retry")
                            .label(ui::t!("history.action.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    );
                    centred(
                        EmptyState::new(ui::t!("history.empty.branch_failed"))
                            .icon(IconName::Warn)
                            .icon_color(cx.theme().colors.warning)
                            .text(message)
                            .actions(actions),
                    )
                }
                DayState::Ready if branch.items.is_empty() => {
                    let actions = div().flex().gap(px(8.)).child(
                        Button::new("empty-branch-clear")
                            .label(ui::t!("history.action.show_all_commits"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_branch_filter(None, cx);
                            })),
                    );
                    centred(
                        EmptyState::new(ui::t!("history.empty.branch_none"))
                            .icon(IconName::Branch)
                            .icon_color(cx.theme().colors.muted)
                            .text(ui::t!("history.empty.branch_none_detail", name = name))
                            .actions(actions),
                    )
                }
                DayState::Ready => self.render_list(cx),
            };
        }
        let state = self.state.clone();
        match state {
            LoadState::Loading { total } => {
                let loaded = self.items.len() as u64;
                let mut column = div().flex_1().min_h_0().w_full().flex().flex_col();
                column = column.child(self.render_load_bar(loaded, total, cx));
                if self.items.is_empty() {
                    column
                        .child(self.render_skeletons(columns, cx))
                        .into_any_element()
                } else {
                    column.child(self.render_list(cx)).into_any_element()
                }
            }
            LoadState::Loaded => {
                if self.items.is_empty() {
                    self.render_no_commits(cx)
                } else {
                    self.render_list(cx)
                }
            }
            LoadState::Cancelled => {
                if self.items.is_empty() {
                    self.render_cancelled(cx)
                } else {
                    // Rows already arrived: keep them and say a retry is
                    // possible instead of showing the full empty state.
                    let colors = cx.theme().colors;
                    let strip = self.status_strip(
                        ui::t!("history.strip.cancelled"),
                        IconName::Warn,
                        colors.warning,
                        false,
                        cx,
                    );
                    let mut column = div().flex_1().min_h_0().w_full().flex().flex_col();
                    column = column.child(strip);
                    column.child(self.render_list(cx)).into_any_element()
                }
            }
            LoadState::Failed(failure) => {
                if self.items.is_empty() {
                    self.render_failure(&failure, cx)
                } else {
                    self.render_incomplete(&failure, cx)
                }
            }
        }
    }

    /// Switches the repository view to Local changes, as the toolbar segment does.
    fn show_local_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.show_changes(window, cx));
        }
    }

    /// Writes the starter `.gitignore` when it is missing, then shows it as an
    /// untracked file in Local changes.
    fn add_gitignore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone().unwrap_or_else(|| self.path.clone());
        let path = root.join(".gitignore");
        if path.exists() {
            ui::toast::show(
                ToastKind::Info,
                ui::t!("history.gitignore.exists"),
                window,
                cx,
            );
        } else if let Err(error) = std::fs::write(&path, STARTER_GITIGNORE) {
            ui::toast::show(
                ToastKind::Error,
                ui::t!("history.gitignore.failed", error = error),
                window,
                cx,
            );
            return;
        } else {
            ui::toast::show(ToastKind::Ok, ui::t!("history.gitignore.added"), window, cx);
        }
        self.show_local_changes(window, cx);
    }

    /// Empty repository: an invitation to make the first commit.
    fn render_no_commits(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let style = body_style(colors);
        let body = BodyText::new().plain(&ui::t!("history.empty.no_commits_body"));
        let actions = div()
            .flex()
            .gap(px(8.))
            .child(
                Button::primary("empty-no-commits-primary")
                    .label(ui::t!("history.empty.go_to_changes"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.show_local_changes(window, cx);
                    })),
            )
            .child(
                Button::new("empty-no-commits-secondary")
                    .label(ui::t!("history.empty.add_gitignore"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_gitignore(window, cx);
                    })),
            );
        centred(
            EmptyState::new(ui::t!("history.empty.no_commits"))
                .icon(IconName::Git)
                .icon_color(colors.muted)
                .body(body.element(&style))
                .actions(actions),
        )
    }

    /// The user stopped the load before it finished.
    fn render_cancelled(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let actions = div().flex().gap(px(8.)).child(
            Button::primary("empty-cancelled-retry")
                .label(ui::t!("history.action.retry"))
                .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
        );
        centred(
            EmptyState::new(ui::t!("history.empty.cancelled"))
                .icon(IconName::Fetch)
                .icon_color(cx.theme().colors.muted)
                .text(ui::t!("history.empty.cancelled_detail"))
                .actions(actions),
        )
    }

    fn render_failure(&mut self, failure: &Failure, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let style = body_style(colors);
        match failure {
            Failure::NotARepository(path) => {
                let path = path.display().to_string();
                let body = BodyText::templated(
                    &ui::t!("history.empty.not_a_repository_body"),
                    &[("path", &path)],
                );
                let actions = div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::primary("empty-not-a-repo-init")
                            .icon(IconName::Init)
                            .label(ui::t!("history.empty.init_here"))
                            .on_click(cx.listener(|this, _, _, cx| this.init_repository(cx))),
                    )
                    .child(
                        Button::new("empty-not-a-repo-open")
                            .label(ui::t!("history.action.open_another"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(workspace) = this.workspace.upgrade() {
                                    workspace.update(cx, |workspace, cx| {
                                        workspace.open_repository_dialog(window, cx);
                                    });
                                }
                            })),
                    );
                centred(
                    EmptyState::new(ui::t!("history.failure.not_a_repository"))
                        .icon(IconName::Folder)
                        .icon_color(colors.muted)
                        .body(body.element(&style))
                        .actions(actions),
                )
            }
            Failure::PathNotFound(path) => {
                let shown = path.display().to_string();
                let remove_path = path.clone();
                let body = BodyText::templated(
                    &ui::t!("history.empty.folder_missing_body"),
                    &[("path", &shown)],
                );
                // Removing the dead entry is the way out: the welcome screen
                // shows the rest of the recent list again. Retry only repeats
                // the same answer.
                let actions = div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::primary("empty-path-missing-remove")
                            .label(ui::t!("history.empty.remove_from_recent"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                crate::update_settings(cx, |settings| {
                                    settings.remove_recent(&remove_path)
                                });
                                if let Some(workspace) = this.workspace.upgrade() {
                                    workspace.update(cx, |workspace, cx| {
                                        workspace.show_welcome(window, cx);
                                    });
                                }
                            })),
                    )
                    .child(
                        Button::new("empty-path-missing-open")
                            .label(ui::t!("history.action.open_another"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(workspace) = this.workspace.upgrade() {
                                    workspace.update(cx, |workspace, cx| {
                                        workspace.open_repository_dialog(window, cx);
                                    });
                                }
                            })),
                    );
                centred(
                    EmptyState::new(ui::t!("history.failure.folder_not_found"))
                        .icon(IconName::Folder)
                        .icon_color(colors.muted)
                        .body(body.element(&style))
                        .actions(actions),
                )
            }
            Failure::GitNotFound => {
                let body = BodyText::templated(
                    &ui::t!("history.empty.git_not_found_body"),
                    &[("git", "git")],
                );
                let actions = div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::primary("empty-git-not-found-settings")
                            .icon(IconName::Gear)
                            .label(ui::t!("history.empty.open_git_settings"))
                            .on_click(cx.listener(|_, _, window, cx| {
                                window.dispatch_action(Box::new(OpenGitSettings), cx);
                            })),
                    )
                    .child(self.retry_git_button("empty-git-not-found-retry", cx));
                centred(
                    EmptyState::new(ui::t!("history.failure.git_not_found"))
                        .body(body.element(&style))
                        .icon(IconName::Err)
                        .icon_color(colors.error)
                        .actions(actions),
                )
            }
            Failure::GitTooOld {
                found,
                required,
                source,
                path,
            } => {
                // `{path}` stays in the template: it becomes a code run.
                let body = BodyText::templated(
                    &ui::t!(
                        "history.empty.git_too_old_body",
                        required = required,
                        source = source_label(*source),
                        found = found
                    ),
                    &[("path", &path.display().to_string())],
                );
                let actions = div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::primary("empty-git-too-old-settings")
                            .icon(IconName::Gear)
                            .label(ui::t!("history.empty.open_git_settings"))
                            .on_click(cx.listener(|_, _, window, cx| {
                                window.dispatch_action(Box::new(OpenGitSettings), cx);
                            })),
                    )
                    .child(self.retry_git_button("empty-git-too-old-retry", cx));
                centred(
                    EmptyState::new(failure.title())
                        .body(body.element(&style))
                        .icon(IconName::Warn)
                        .icon_color(colors.warning)
                        .actions(actions),
                )
            }
            Failure::Git {
                command,
                code,
                stderr,
            } => {
                let template = match code {
                    Some(code) => ui::t!("history.empty.git_failed_body", code = code),
                    None => ui::t!("history.empty.git_stopped_body"),
                };
                let body =
                    BodyText::templated(&template, &[("command", &format!("git {command}"))]);
                let actions = div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::primary("empty-git-error-retry")
                            .icon(IconName::Fetch)
                            .label(ui::t!("history.action.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    )
                    .child(
                        Button::new("empty-git-error-copy")
                            .icon(IconName::Copy)
                            .label(ui::t!("history.action.copy_details"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let LoadState::Failed(failure) = &this.state {
                                    if let Some(details) = failure.copy_details() {
                                        cx.write_to_clipboard(ClipboardItem::new_string(details));
                                    }
                                }
                            })),
                    );
                let state = EmptyState::new(failure.title())
                    .body(body.element(&style))
                    .icon(IconName::Err)
                    .icon_color(colors.error)
                    .actions(actions);
                // Git always says something on stderr; an empty box would only
                // be noise for a process that was killed.
                let state = if stderr.is_empty() {
                    state
                } else {
                    state.error(stderr.clone())
                };
                centred(state)
            }
            Failure::Other { message } => {
                let actions = div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        Button::primary("empty-other-retry")
                            .icon(IconName::Fetch)
                            .label(ui::t!("history.action.retry"))
                            .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                    )
                    .child(
                        Button::new("empty-other-copy")
                            .icon(IconName::Copy)
                            .label(ui::t!("history.action.copy_details"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let LoadState::Failed(failure) = &this.state {
                                    if let Some(details) = failure.copy_details() {
                                        cx.write_to_clipboard(ClipboardItem::new_string(details));
                                    }
                                }
                            })),
                    );
                centred(
                    EmptyState::new(failure.title())
                        .icon(IconName::Err)
                        .icon_color(colors.error)
                        .error(message.clone())
                        .actions(actions),
                )
            }
        }
    }

    /// Retry through the workspace: it resolves git again and reopens the
    /// repository with the new handle.
    fn retry_git_button(&self, id: &'static str, cx: &mut Context<Self>) -> Button {
        let workspace = self.workspace.clone();
        Button::new(id)
            .label(ui::t!("history.action.retry"))
            .on_click(cx.listener(move |_, _, window, cx| {
                workspace
                    .update(cx, |workspace, cx| workspace.retry_git(window, cx))
                    .ok();
            }))
    }

    /// The log broke after rows had arrived: keep the rows and say what
    /// happened in a strip under the header.
    fn render_incomplete(&mut self, failure: &Failure, cx: &mut Context<Self>) -> AnyElement {
        let text: SharedString = match failure {
            Failure::Git { command, .. } => {
                ui::t!("history.strip.git_failed", command = command)
            }
            Failure::Other { message } => ui::t!("history.strip.generic", message = message),
            _ => ui::t!("history.strip.incomplete"),
        };
        let colors = cx.theme().colors;
        let strip = self.status_strip(text, IconName::Err, colors.error, true, cx);
        let mut column = div().flex_1().min_h_0().w_full().flex().flex_col();
        column = column.child(strip);
        column.child(self.render_list(cx)).into_any_element()
    }

    /// One-line strip above the rows: what went wrong, Retry and (for a
    /// failure that has details) Copy details.
    fn status_strip(
        &mut self,
        text: SharedString,
        icon: IconName,
        color: gpui::Hsla,
        copy_details: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = cx.theme().colors;
        let mut strip = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(6.))
            .bg(colors.surface)
            .border_b_1()
            .border_color(colors.border)
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(Icon::new(icon).size(px(14.)).color(color))
            .child(SelectableText::new(
                gpui::ElementId::Name("history-strip-text".into()),
                text,
            ))
            .child(div().flex_1())
            .child(
                Button::new("history-strip-retry")
                    .label(ui::t!("history.action.retry"))
                    .size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
            );
        if copy_details {
            strip = strip.child(
                Button::new("history-strip-copy")
                    .label(ui::t!("history.action.copy_details"))
                    .size(ButtonSize::Small)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let LoadState::Failed(failure) = &this.state {
                            if let Some(details) = failure.copy_details() {
                                cx.write_to_clipboard(ClipboardItem::new_string(details));
                            }
                        }
                    })),
            );
        }
        strip
    }
}

impl HistoryView {
    /// The whole table for a pane this wide: the header, then the body for the
    /// current state. Called with the width the pane was actually assigned.
    pub(super) fn render_at(&mut self, pane_width: f32, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors;
        let columns = columns(
            pane_width,
            self.graph_width,
            self.author_width,
            self.date_width,
            self.hash_width,
        );
        // The virtualized rows are painted after this and must agree with the
        // header.
        self.columns = columns;
        self.summary_width = summary_width(pane_width, columns);
        let body = self.render_body(columns, cx);
        // The column header stays above every state.
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.bg)
            .text_color(colors.text)
            .font_family(FONT_UI)
            // Esc with the list (or anything under it) focused clears the
            // day filter; without one it goes on to the next handler.
            .on_action(cx.listener(|view, _: &Cancel, _, cx| {
                if view.day_rows.is_some() {
                    view.set_day_filter(None, cx);
                } else if view.branch_rows.is_some() {
                    view.set_branch_filter(None, cx);
                } else {
                    cx.propagate();
                }
            }))
            .child(self.render_header(columns, pane_width, cx))
            .children(self.render_branch_bar(cx))
            .child(body)
            .into_any_element()
    }
}

/// A body sentence with inline code runs, laid out as one wrapped paragraph.
pub(super) struct BodyText {
    pub(super) text: String,
    pub(super) code: Vec<std::ops::Range<usize>>,
}

impl BodyText {
    pub(super) fn new() -> Self {
        Self {
            text: String::new(),
            code: Vec::new(),
        }
    }

    /// A plain run in the body font.
    pub(super) fn plain(mut self, text: &str) -> Self {
        self.text.push_str(text);
        self
    }

    /// A run of inline code, drawn in the mono font at the same colour.
    pub(super) fn code(mut self, text: &str) -> Self {
        let start = self.text.len();
        self.text.push_str(text);
        self.code.push(start..self.text.len());
        self
    }

    /// A whole translated sentence whose `{name}` placeholders become code runs
    /// with the matching value; the rest is plain. Translators see one
    /// sentence, so word order can differ per language.
    fn templated(template: &str, code: &[(&str, &str)]) -> Self {
        let names: Vec<&str> = code.iter().map(|(name, _)| *name).collect();
        ui::i18n::split_template(template, &names)
            .into_iter()
            .fold(Self::new(), |body, piece| match piece {
                ui::i18n::Piece::Text(text) => body.plain(&text),
                ui::i18n::Piece::Slot(index) => body.code(code[index].1),
            })
    }

    /// The styled runs for [`Self::element`]: one per plain or code stretch.
    ///
    /// `StyledText::with_font_family_overrides` has no visible effect in this
    /// GPUI snapshot, so the runs are built explicitly; only the family
    /// differs, the size comes from the parent's text style.
    pub(super) fn runs(&self, style: &TextStyle) -> Vec<TextRun> {
        let mut runs = Vec::new();
        let mut start = 0;
        for range in &self.code {
            if start < range.start {
                runs.push(style.to_run(range.start - start));
            }
            let mut code_style = style.clone();
            code_style.font_family = FONT_MONO.into();
            runs.push(code_style.to_run(range.len()));
            start = range.end;
        }
        if start < self.text.len() {
            runs.push(style.to_run(self.text.len() - start));
        }
        runs
    }

    fn element(self, style: &TextStyle) -> StyledText {
        let runs = self.runs(style);
        StyledText::new(self.text).with_runs(runs)
    }
}

/// The empty-state body's text style: muted, 12px, the UI font. The code runs
/// are the same, only with the mono family.
pub(super) fn body_style(colors: ThemeColors) -> TextStyle {
    TextStyle {
        color: colors.muted,
        font_family: FONT_UI.into(),
        font_size: FS_SM.into(),
        ..TextStyle::default()
    }
}

/// The empty states share the centre of the area under the header.
fn centred(state: EmptyState) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(FS_SM)
        .child(state)
        .into_any_element()
}

/// The graph column's placeholder: a lane line and one dot per row.
fn graph_skeleton(width: Pixels, colors: ThemeColors) -> Div {
    // The lane centre, plus the half-width of the 2 px line the placeholder
    // draws there. (The skeleton's dot is centred on the same x.)
    let centre = theme::LANE_WIDTH * 0.5 + px(1.);
    div()
        .w(width)
        .h_full()
        .flex_none()
        .relative()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(centre - px(1.))
                .w(px(2.))
                .bg(colors.border_strong),
        )
        .child(
            div()
                .absolute()
                .left(centre - px(4.5))
                .top(px(8.5))
                .w(px(9.))
                .h(px(9.))
                .rounded(px(4.5))
                .bg(colors.border_strong),
        )
}

/// A skeleton bar's width in pixels for its column.
pub(super) fn skeleton_width(column: SkeletonColumn, index: usize, columns: Columns) -> Pixels {
    let fraction = skeleton_percent(column, index) / 100.;
    let width = match column {
        SkeletonColumn::Summary => SKELETON_SUMMARY_REF,
        SkeletonColumn::Author => columns.author.unwrap_or(0.),
        SkeletonColumn::Date => columns.date,
        SkeletonColumn::Hash => columns.hash.unwrap_or(0.),
    };
    px(width * fraction)
}

/// The dashed "fork point" note after the fork-point row's summary.
fn fork_note(colors: ThemeColors) -> impl IntoElement {
    div()
        .flex_none()
        .ml(px(8.))
        .px(px(6.))
        .h(px(16.))
        .flex()
        .items_center()
        .rounded(R_SM)
        .border_1()
        .border_dashed()
        .border_color(colors.border_strong)
        .text_color(colors.muted)
        .text_size(FS_XS)
        .child(ui::t!("history.badge.fork_point"))
}

/// The 7-character abbreviated hash the history table shows.
pub(super) fn short_hash(id: &Oid) -> String {
    let mut hash = id.to_string();
    hash.truncate(7);
    hash
}

/// One cell's text with every matched run painted `highlight`.
///
/// GPUI text runs carry a background colour but no corner radius, so the
/// design's 3px radius is dropped: the highlight is a plain rectangle.
fn highlighted_text(
    text: &str,
    ranges: &[std::ops::Range<usize>],
    style: &TextStyle,
    highlight: gpui::Hsla,
) -> StyledText {
    StyledText::new(text.to_owned()).with_runs(text_runs(text, ranges, style, highlight))
}

/// The runs behind [`highlighted_text`]: plain stretches in `style`, matched
/// stretches in `style` plus the background. Ranges that are empty, outside
/// the text or not on a character boundary are ignored.
pub(super) fn text_runs(
    text: &str,
    ranges: &[std::ops::Range<usize>],
    style: &TextStyle,
    highlight: gpui::Hsla,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let mut cursor = 0;
    for range in ranges {
        let start = range.start.max(cursor);
        let end = range.end.min(text.len());
        if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        if cursor < start {
            runs.push(style.to_run(start - cursor));
        }
        let mut matched = style.clone();
        matched.background_color = Some(highlight);
        runs.push(matched.to_run(end - start));
        cursor = end;
    }
    if cursor < text.len() {
        runs.push(style.to_run(text.len() - cursor));
    }
    runs
}

/// The date cell's tooltip: `YYYY-MM-DD HH:MM UTC`.
pub(super) fn format_time_tooltip(unix: i64) -> String {
    format!("{} UTC", format_time(unix))
}

/// `YYYY-MM-DD HH:MM` in UTC, for the date cell's tooltip.
pub(super) fn format_time(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    let secs = unix.rem_euclid(86_400);
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60
    )
}
