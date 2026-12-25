//! What the Changes view draws: the merge banner, the two file lists, the diff
//! pane, the commit box, and the helpers only they use.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    canvas, div, point, px, uniform_list, AnyElement, App, Bounds, Context, Div, FontWeight,
    IntoElement, ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, Pixels, SharedString,
    Window,
};

use git_core::{ChangeKind, Operation, WorkingFile, WorkingStatus};
use ui::actions::{Cancel, SelectNext, SelectPrev};
use ui::metrics::{FONT_MONO, FS_SM, FS_XS};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{
    Banner, Button, ButtonSize, CountPill, FileRow, IconName, Scrollbar, SegmentItem, Segmented,
    SelectableText, Skeleton, Switch,
};

use crate::diff_model::RowKind;
use crate::diff_rows::{
    diff_gutter, diff_marker, diff_note, diff_width, split_row, split_width, styled_diff_text,
    SplitStyle, DIFF_GUTTER, DIFF_ROW,
};
use crate::settings::DiffLayout;
use crate::syntax::Highlighted;

use super::{
    anchor_or_pointer, can_commit, files_of, merge_banner_kind, message_counters, ChangesDiff,
    ChangesView, CommitChanges, ConflictFile, ConflictKind, DiffState, DiscardSelected, MenuAnchor,
    OpenConflictMenu, Selection, Side, StageSelected, StatusState, BODY_LIMIT, FILES_WIDTH, SIDES,
    SUBJECT_LIMIT,
};

impl ChangesView {
    /// The operation banner of a merge or squash in progress.
    fn render_merge_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let merge = self.merge.as_ref()?;
        let squash = self.squashing();
        let left = self.conflicted_count();
        let head = self.head_label();
        let busy = self.busy;
        let view = cx.entity();
        // A squash message does not name the branch, so it has no branch title.
        let title = match &merge.branch {
            _ if squash => ui::t!("changes.squash.title_unknown", head = head),
            Some(branch) => ui::t!("changes.merge.title", branch = branch, head = head),
            None => ui::t!("changes.merge.title_unknown", head = head),
        };
        let abort_label = if squash {
            ui::t!("changes.squash.abort")
        } else {
            ui::t!("changes.merge.abort")
        };
        let commit_label = if squash {
            ui::t!("changes.squash.commit")
        } else {
            ui::t!("changes.merge.commit")
        };
        let kind = merge_banner_kind(left);
        let actions = if self.confirming_abort {
            let keep_view = view.clone();
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::danger("merge-abort-confirm")
                        .size(ButtonSize::Small)
                        .label(abort_label.clone())
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| view.abort_merge(cx));
                        }),
                )
                .child(
                    Button::new("merge-abort-keep")
                        .size(ButtonSize::Small)
                        .label(ui::t!("changes.merge.keep"))
                        .focus_handle(self.keep_focus.clone())
                        .on_click(move |_, _, cx| {
                            keep_view.update(cx, |view, cx| {
                                view.confirming_abort = false;
                                cx.notify();
                            });
                        }),
                )
        } else {
            let abort_view = view.clone();
            let can = can_commit(!squash, false, self.staged_count(), left) && !busy;
            let mut commit = Button::primary("merge-commit")
                .size(ButtonSize::Small)
                .label(commit_label)
                .disabled(!can);
            if left > 0 {
                commit = commit.tooltip(ui::t!("changes.merge.resolve_first"));
            }
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::danger("merge-abort")
                        .size(ButtonSize::Small)
                        .label(abort_label)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            abort_view.update(cx, |view, cx| {
                                view.confirming_abort = true;
                                // Safe choice first: Enter / Space keep merging.
                                window.focus(&view.keep_focus, cx);
                                cx.notify();
                            });
                        }),
                )
                .child(commit.on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| view.commit(window, cx));
                }))
        };
        let detail = if self.confirming_abort {
            match &merge.branch {
                _ if squash => ui::t!("changes.squash.abort_confirm", head = head),
                Some(branch) => {
                    ui::t!("changes.merge.abort_confirm", branch = branch, head = head)
                }
                None => ui::t!("changes.merge.abort_confirm_unknown", head = head),
            }
        } else if left == 0 {
            if squash {
                ui::t!("changes.squash.resolved")
            } else {
                ui::t!("changes.merge.resolved")
            }
        } else {
            ui::i18n::t_count("changes.merge.left", left as u64, &[])
        };
        Some(
            div()
                .w_full()
                .flex_none()
                .debug_selector(|| "merge-banner".to_string())
                .child(
                    Banner::new(kind, title)
                        .body(detail)
                        .flat()
                        .trailing(actions),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        if self.refocus {
            self.refocus = false;
            window.focus(&self.focus, cx);
        }
        // A list emptied while it holds the focus gives it up: the selection has
        // moved to another group, and the row keys would act on it.
        let emptied = SIDES.into_iter().any(|side| {
            self.file_list(side).focus.is_focused(window)
                && self
                    .status()
                    .is_none_or(|status| files_of(status, side).is_empty())
        });
        if emptied {
            window.focus(&self.focus, cx);
        }
        let pane_width = (f32::from(window.viewport_size().width) - FILES_WIDTH - 560.).max(320.);
        div()
            .size_full()
            .flex()
            .flex_col()
            .debug_selector(|| "changes-view".to_string())
            .key_context("changes")
            .track_focus(&self.focus)
            // While the conflict editor covers the lists, their keys do nothing.
            .on_action(cx.listener(|view, _: &CommitChanges, window, cx| {
                if view.editor.is_none() {
                    view.commit(window, cx);
                }
            }))
            .on_action(cx.listener(|view, _: &StageSelected, _, cx| {
                if view.editor.is_none() {
                    view.stage_selected(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &DiscardSelected, _, cx| {
                if view.editor.is_none() {
                    view.ask_discard_selected(cx);
                }
            }))
            .on_action(cx.listener(|view, _: &OpenConflictMenu, window, cx| {
                if view.editor.is_none() {
                    view.open_selected_conflict_menu(window, cx);
                }
            }))
            // Esc in the abort confirm is "Keep merging"; otherwise it goes on.
            .on_action(cx.listener(|view, _: &Cancel, _, cx| {
                if view.confirming_abort {
                    view.confirming_abort = false;
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|view, _: &SelectNext, _, cx| {
                view.step_selection(1, cx);
            }))
            .on_action(cx.listener(|view, _: &SelectPrev, _, cx| {
                view.step_selection(-1, cx);
            }))
            .children(self.render_merge_banner(cx))
            .map(
                |this| match self.editor.as_ref().map(|(editor, _)| editor.clone()) {
                    // The editor takes the whole centre area, commit box included.
                    Some(editor) => this.child(div().flex_1().min_h_0().w_full().child(editor)),
                    None => this
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .flex()
                                .child(self.render_files(cx))
                                .child(self.render_diff(pane_width, colors, cx)),
                        )
                        .child(self.render_commit_box(cx)),
                },
            )
    }

    /// The primary "Resolve…" button of a conflicted file's diff pane.
    fn resolve_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let conflicted = self
            .selection
            .is_some_and(|selection| selection.side == Side::Conflicted);
        if !conflicted || self.operation == Operation::None || self.git.is_err() {
            return None;
        }
        let view = cx.entity();
        Some(
            Button::primary("resolve-conflict")
                .size(ButtonSize::Small)
                .label(ui::t!("changes.editor.open_button"))
                .on_click(move |_, window, cx| {
                    view.update(cx, |view, cx| {
                        view.open_selected_conflict_editor(window, cx);
                    });
                }),
        )
    }

    fn render_files(&mut self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let view = cx.entity();
        let confirm = self.confirming_discard.and_then(|selection| {
            self.file(selection)
                .map(|file| (selection, file.path.clone()))
        });
        let mut panel = div()
            .w(px(FILES_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_start()
            .border_r_1()
            .border_color(colors.border);
        if let Some((selection, path)) = confirm {
            let discard_view = view.clone();
            let cancel_view = view.clone();
            panel = panel.child(
                div()
                    .w_full()
                    .flex_none()
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .bg(colors.surface)
                    .border_b_1()
                    .border_color(colors.border)
                    .text_size(FS_SM)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(ui::t!("changes.discard.confirm", path = path)),
                    )
                    .child(
                        Button::danger("confirm-discard")
                            .size(ButtonSize::Small)
                            .label(ui::t!("changes.discard.button"))
                            .on_click(move |_, _, cx| {
                                discard_view.update(cx, |view, cx| {
                                    view.discard(selection.side, selection.index, cx);
                                });
                            }),
                    )
                    .child(
                        Button::new("cancel-discard")
                            .size(ButtonSize::Small)
                            .label(ui::t!("changes.discard.cancel"))
                            .on_click(move |_, _, cx| {
                                cancel_view.update(cx, |view, cx| {
                                    view.confirming_discard = None;
                                    cx.notify();
                                });
                            }),
                    ),
            );
        }

        // Empty lists while loading or failed; one refcount bump when loaded.
        let status = match &self.state {
            StatusState::Loaded(status) => status.clone(),
            _ => Arc::default(),
        };
        if !status.conflicted.is_empty() {
            panel = panel.child(self.render_group(
                Side::Conflicted,
                ui::t!("changes.group.conflicts"),
                SharedString::default(),
                status.clone(),
                cx,
            ));
        }
        panel
            .child(self.render_group(
                Side::Unstaged,
                ui::t!("changes.group.unstaged"),
                ui::t!("changes.group.unstaged_empty"),
                status.clone(),
                cx,
            ))
            .child(self.render_group(
                Side::Staged,
                ui::t!("changes.group.staged"),
                ui::t!("changes.group.staged_empty"),
                status,
                cx,
            ))
    }

    /// The rows of one group in `range`, for the virtualised list.
    fn render_group_rows(
        &mut self,
        side: Side,
        files: &[WorkingFile],
        tips: &RowTips,
        range: std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let busy = self.busy;
        let view = cx.entity();
        let conflict_button_bounds = self.conflict_button_bounds.clone();
        // A row that is not drawn now must not leave its bounds behind.
        if side == Side::Conflicted {
            conflict_button_bounds.borrow_mut().clear();
        }
        let side_name = side_id(side);
        let mut rows = Vec::with_capacity(range.len());
        for (index, file) in files.iter().enumerate().skip(range.start).take(range.len()) {
            let selected = self.selection == Some(Selection { side, index });
            let status = status_letter(file);
            let path = file.path.clone();
            let mut row = FileRow::new(format!("changes-{side_name}-{index}"), status, path)
                .added(file.added)
                .deleted(file.deleted)
                .selected(selected);
            let select_view = view.clone();
            let stage_view = view.clone();
            let discard_view = view.clone();
            let stage_icon = if side == Side::Unstaged {
                IconName::Plus
            } else {
                IconName::Minus
            };
            if side == Side::Conflicted {
                let menu_view = view.clone();
                let path = file.path.clone();
                let button_bounds = conflict_button_bounds.clone();
                let slot = conflict_button_bounds.clone();
                row = row.action(
                    div()
                        .relative()
                        .child(
                            Button::ghost(format!("resolve-{index}"))
                                .size(ButtonSize::Xs)
                                // No tooltip: it would stay on top of the menu this opens.
                                .label("…")
                                .disabled(busy)
                                .on_click(move |_, window, cx| {
                                    let path = path.clone();
                                    // Anchored to the button itself, not the mouse.
                                    let anchor = button_bounds.borrow().get(&index).copied();
                                    menu_view.update(cx, |view, cx| {
                                        view.select(Side::Conflicted, index, cx);
                                        let anchor = anchor_or_pointer(anchor, window);
                                        view.open_conflict_menu(path, anchor, window, cx);
                                    });
                                }),
                        )
                        .child(bounds_probe(slot, index)),
                );
            } else {
                row = row.action(
                    Button::ghost(format!("stage-{side:?}-{index}"))
                        .size(ButtonSize::Xs)
                        .icon_only(stage_icon)
                        .tooltip(tips.stage.clone())
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            stage_view.update(cx, |view, cx| view.stage_file(side, index, cx));
                        }),
                );
            }
            if side == Side::Unstaged {
                row = row.action(
                    Button::ghost(format!("discard-{side:?}-{index}"))
                        .size(ButtonSize::Xs)
                        .icon_only(IconName::Undo)
                        .tooltip(tips.discard.clone())
                        .disabled(busy)
                        .on_click(move |_, _, cx| {
                            let confirm =
                                crate::read_settings(cx, |settings| settings.confirm_discard);
                            discard_view.update(cx, |view, cx| {
                                if confirm {
                                    view.confirming_discard = Some(Selection { side, index });
                                    cx.notify();
                                } else {
                                    view.discard(side, index, cx);
                                }
                            });
                        }),
                );
            }
            let debug_id = format!("changes-{side_name}-{index}");
            let menu_view = view.clone();
            let menu_path = file.path.clone();
            rows.push(
                // A uniform_list does not stretch its items: the full-width
                // wrapper holds the row and its side margins.
                div()
                    .w_full()
                    .debug_selector(move || debug_id.clone())
                    .key_context(row_context(side))
                    .when(side == Side::Conflicted, |this| {
                        this.on_mouse_down(
                            MouseButton::Right,
                            move |event: &MouseDownEvent, window, cx| {
                                let position = event.position;
                                let path = menu_path.clone();
                                menu_view.update(cx, |view, cx| {
                                    view.select(Side::Conflicted, index, cx);
                                    view.open_conflict_menu(
                                        path,
                                        MenuAnchor::Pointer(position),
                                        window,
                                        cx,
                                    );
                                });
                            },
                        )
                    })
                    .child(row.on_click(move |_, _, cx| {
                        select_view.update(cx, |view, cx| view.select(side, index, cx));
                    })),
            );
        }
        rows
    }

    /// One group: its header and the virtualised list of its files.
    fn render_group(
        &mut self,
        side: Side,
        title: SharedString,
        empty: SharedString,
        status: Arc<WorkingStatus>,
        cx: &mut Context<Self>,
    ) -> Div {
        let colors = cx.theme().colors;
        let busy = self.busy;
        let has_conflicts = self.conflicted_count() > 0;
        let all_view = cx.entity();
        let all_label = match side {
            Side::Unstaged | Side::Conflicted => ui::t!("changes.group.stage_all"),
            Side::Staged => ui::t!("changes.group.unstage_all"),
        };
        let count = files_of(&status, side).len();
        let list = self.file_list(side);
        let (scroll, list_focus) = (list.scroll.clone(), list.focus.clone());
        let root_focus = self.focus.clone();
        let body = if count == 0 {
            // A list that was emptied, also by a reload, starts at the top again.
            scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.), px(0.)));
            div()
                .px(px(16.))
                .py(px(10.))
                .text_size(FS_SM)
                .text_color(colors.muted)
                .child(empty)
        } else {
            let tips = RowTips::new(side, cx);
            let rows = uniform_list(
                SharedString::from(format!("changes-scroll-{side:?}")),
                count,
                cx.processor(move |view, range, _, cx| {
                    view.render_group_rows(side, files_of(&status, side), &tips, range, cx)
                }),
            )
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .w_full();
            div()
                .size_full()
                .flex()
                .child(rows)
                .child(Scrollbar::uniform(
                    SharedString::from(format!("changes-scroll-{side:?}-bar")),
                    scroll,
                ))
        };
        let conflicts = side == Side::Conflicted;
        let stage_all = Button::new(format!("stage-all-{side:?}"))
            .size(ButtonSize::Small)
            .label(all_label)
            .disabled(busy || count == 0)
            .on_click(move |_, _, cx| {
                all_view.update(cx, |view, cx| view.stage_all(side, cx));
            });
        // The conflicts group keeps its natural height (up to a few rows, then
        // it scrolls) so the two lists below stay visible.
        let conflicts_height = px(34. + count.min(6) as f32 * f32::from(cx.theme().row_height));
        div()
            .w_full()
            .when(conflicts, |this| this.flex_none().h(conflicts_height))
            .when(!conflicts, |this| this.flex_1().min_h_0())
            .flex()
            .flex_col()
            .when(
                side == Side::Staged || (side == Side::Unstaged && has_conflicts),
                |this| this.border_t_1().border_color(colors.border),
            )
            .child(
                div()
                    .w_full()
                    .h(px(34.))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .bg(colors.surface)
                    .border_b_1()
                    .border_color(colors.border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(CountPill::new(count.to_string()))
                    .child(div().flex_1())
                    .when(!conflicts, |this| this.child(stage_all)),
            )
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&list_focus)
                    .key_context(row_context(side))
                    // A click beside the rows focuses the view, as it did
                    // before the list could hold the focus.
                    .on_any_mouse_down(move |_, window, cx| {
                        if !window.default_prevented() {
                            window.focus(&root_focus, cx);
                            window.prevent_default();
                        }
                    })
                    .child(body),
            )
    }

    fn render_diff(&mut self, pane_width: f32, colors: ThemeColors, cx: &mut Context<Self>) -> Div {
        let selection = self.selection;
        let path = selection
            .and_then(|selection| self.file(selection))
            .map(|file| match &file.old_path {
                Some(old) => format!("{} ← {old}", file.path),
                None => file.path.clone(),
            });
        let hunks = self
            .diff_data()
            .map(|data| data.diff.hunks.len())
            .unwrap_or(0);
        let layout = self.layout;
        let view = cx.entity();
        let mut toolbar = div()
            .h(px(34.))
            .flex_none()
            .pl(px(16.))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(colors.border);
        toolbar = toolbar.child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(FONT_MONO)
                .text_size(FS_SM)
                .text_color(colors.text)
                .child(path.unwrap_or_default()),
        );
        if let Some(selection) = selection {
            let label = match selection.side {
                Side::Conflicted => ui::t!("changes.conflict.label"),
                side => {
                    let side = match side {
                        Side::Unstaged => ui::t!("changes.side.unstaged"),
                        _ => ui::t!("changes.side.staged"),
                    };
                    ui::i18n::t_count("changes.diff.side_hunks", hunks as u64, &[("side", &side)])
                }
            };
            toolbar = toolbar.child(
                div()
                    .flex_none()
                    .text_size(FS_SM)
                    .text_color(colors.muted)
                    .child(label),
            );
        }
        toolbar = toolbar.child(
            Segmented::new("changes-layout")
                .small()
                .item(
                    SegmentItem::new(ui::t!("changes.layout.unified"))
                        .with_icon(IconName::Unified)
                        .id("changes-unified"),
                )
                .item(
                    SegmentItem::new(ui::t!("changes.layout.split"))
                        .with_icon(IconName::Split)
                        .id("changes-split"),
                )
                .selected(if layout == DiffLayout::Split { 1 } else { 0 })
                .on_select(move |index, _, cx| {
                    let layout = if index == 1 {
                        DiffLayout::Split
                    } else {
                        DiffLayout::Unified
                    };
                    view.update(cx, |view, cx| view.set_layout(layout, cx));
                }),
        );

        let body = match &self.diff {
            DiffState::Empty => diff_note(ui::t!("changes.diff.select_file"), colors),
            DiffState::Loading => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(12.))
                .child(Skeleton::new("changes-diff-skeleton-1", px(320.)))
                .child(Skeleton::new("changes-diff-skeleton-2", px(260.)))
                .child(Skeleton::new("changes-diff-skeleton-3", px(290.))),
            DiffState::Failed(message) => div()
                .flex_1()
                .min_h_0()
                .p(px(12.))
                .text_color(colors.error)
                .child(SelectableText::new(
                    gpui::ElementId::Name("changes-diff-error".into()),
                    message.clone(),
                )),
            DiffState::Conflict(data) => {
                let resolve = self.resolve_button(cx);
                if data.binary {
                    diff_note(ui::t!("changes.diff.binary"), colors)
                        .flex_col()
                        .gap(px(12.))
                        .children(resolve)
                } else if data.missing {
                    diff_note(ui::t!("changes.conflict.no_file"), colors)
                        .flex_col()
                        .gap(px(12.))
                        .children(resolve)
                } else {
                    let row_width = conflict_width(self.mono_cell, data.columns, pane_width);
                    let data = data.clone();
                    let list = uniform_list(
                        "changes-conflict",
                        data.lines.len(),
                        cx.processor(move |view, range, window, cx| {
                            view.render_conflict_rows(data.clone(), range, row_width, window, cx)
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex_none()
                                .px(px(16.))
                                .py(px(6.))
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .text_size(FS_SM)
                                .text_color(colors.muted)
                                .border_b_1()
                                .border_color(colors.border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(ui::t!("changes.conflict.note")),
                                )
                                .children(resolve),
                        )
                        .child(div().flex_1().min_h_0().flex().child(list).child(
                            Scrollbar::uniform("changes-diff-bar", self.diff_scroll.clone()),
                        ))
                }
            }
            DiffState::Loaded(data) => {
                if data.diff.binary {
                    diff_note(ui::t!("changes.diff.binary"), colors)
                } else if data.rows.is_empty() {
                    diff_note(ui::t!("changes.diff.no_changes"), colors)
                } else if layout == DiffLayout::Split {
                    let row_width = split_width(pane_width);
                    let data = data.clone();
                    let list = uniform_list(
                        "changes-diff",
                        data.split_rows.len(),
                        cx.processor(move |view, range, window, cx| {
                            view.render_split_rows(data.clone(), range, row_width, window, cx)
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(list)
                        .child(Scrollbar::uniform(
                            "changes-diff-bar",
                            self.diff_scroll.clone(),
                        ))
                } else {
                    let row_width = diff_width(self.mono_cell, data.columns, pane_width);
                    let data = data.clone();
                    let list = uniform_list(
                        "changes-diff",
                        data.rows.len(),
                        cx.processor(move |view, range, window, cx| {
                            view.render_unified_rows(data.clone(), range, row_width, window, cx)
                        }),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .track_scroll(&self.diff_scroll)
                    .flex_1()
                    .min_h_0()
                    .w_full();
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .child(list)
                        .child(Scrollbar::uniform(
                            "changes-diff-bar",
                            self.diff_scroll.clone(),
                        ))
                }
            }
        };

        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .text_size(cx.theme().mono_font_size)
            .child(toolbar)
            .child(body)
    }

    fn render_unified_rows(
        &mut self,
        data: Arc<ChangesDiff>,
        range: std::ops::Range<usize>,
        row_width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let pane_width = px(f32::from(row_width));
        let show_numbers = crate::read_settings(cx, |settings| settings.diff_line_numbers);
        let selection = self.selection;
        let staged = selection.is_some_and(|selection| selection.side.staged());
        let can_pick = selection.is_some_and(|selection| self.can_pick(selection));
        let hunk_button_allowed = selection.is_some_and(|selection| {
            self.file(selection).is_some_and(|file| {
                matches!(
                    file.kind,
                    ChangeKind::Added | ChangeKind::Modified | ChangeKind::Deleted
                ) && !(selection.side == Side::Staged && file.kind == ChangeKind::Added)
            })
        });
        range
            .filter_map(|index| {
                let row = data.rows.get(index)?;
                let row = row.clone();
                match row.kind {
                    RowKind::Hunk => {
                        let hunk = row.hunk.unwrap_or(0);
                        let picked = self.picked_in(hunk);
                        let label = match (picked, staged) {
                            (0, false) => ui::t!("changes.hunk.stage"),
                            (0, true) => ui::t!("changes.hunk.unstage"),
                            (n, false) => {
                                ui::i18n::t_count("changes.hunk.stage_lines", n as u64, &[])
                            }
                            (n, true) => {
                                ui::i18n::t_count("changes.hunk.unstage_lines", n as u64, &[])
                            }
                        };
                        let stage_view = cx.entity();
                        let button = Button::new(format!("changes-hunk-{hunk}"))
                            .size(ButtonSize::Small)
                            .label(label)
                            .disabled(self.busy || !hunk_button_allowed)
                            .on_click(move |_, _, cx| {
                                stage_view.update(cx, |view, cx| view.stage_hunk(hunk, cx));
                            });
                        Some(
                            div()
                                .id(SharedString::from(format!("changes-hunk-row-{index}")))
                                .h(px(DIFF_ROW))
                                .w(pane_width)
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .pl(px(8.))
                                .pr(px(6.))
                                .bg(colors.diff_hunk_bg)
                                .text_size(FS_SM)
                                .text_color(colors.muted)
                                .child(div().flex_1().min_w_0().truncate().child(row.text.clone()))
                                .child(button)
                                .into_any_element(),
                        )
                    }
                    RowKind::Note => Some(
                        div()
                            .h(px(DIFF_ROW))
                            .w(row_width)
                            .flex_none()
                            .flex()
                            .items_center()
                            .px(px(8.))
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .child(row.text.clone())
                            .into_any_element(),
                    ),
                    RowKind::Context | RowKind::Added | RowKind::Removed => {
                        let (old_background, new_background, line_background, strong) =
                            match row.kind {
                                RowKind::Added => (
                                    None,
                                    Some(colors.diff_add_bg),
                                    Some(colors.diff_add_bg),
                                    colors.diff_add_strong,
                                ),
                                RowKind::Removed => (
                                    Some(colors.diff_del_bg),
                                    None,
                                    Some(colors.diff_del_bg),
                                    colors.diff_del_strong,
                                ),
                                _ => (None, None, None, colors.diff_add_strong),
                            };
                        let picked = row
                            .line
                            .zip(row.hunk)
                            .is_some_and(|(line, hunk)| self.picked.contains(&(hunk, line)));
                        let target = row
                            .line
                            .zip(row.hunk)
                            .filter(|_| matches!(row.kind, RowKind::Added | RowKind::Removed));
                        let pick_view = cx.entity();
                        let gutter = div()
                            .id(SharedString::from(format!("changes-gutter-{index}")))
                            .flex()
                            .flex_none()
                            .h_full()
                            .when(can_pick && target.is_some(), |this| this.cursor_pointer())
                            .on_click(move |event, _, cx| {
                                let Some((line, hunk)) = target else {
                                    return;
                                };
                                let shift = event.modifiers().shift;
                                pick_view.update(cx, |view, cx| {
                                    view.toggle_pick(hunk, line, shift, cx);
                                });
                            })
                            .when(show_numbers, |this| {
                                this.child(diff_gutter(row.old_line, old_background, colors))
                                    .child(diff_gutter(row.new_line, new_background, colors))
                            });
                        let mut element = div()
                            .id(SharedString::from(format!("changes-row-{index}")))
                            .relative()
                            .h(px(DIFF_ROW))
                            .w(row_width)
                            .flex_none()
                            .flex()
                            .items_center()
                            .whitespace_nowrap()
                            .child(gutter)
                            .child(diff_marker(row.kind, line_background, colors));
                        if picked {
                            element = element.child(
                                div()
                                    .absolute()
                                    .left(px(0.))
                                    .top(px(0.))
                                    .w(px(3.))
                                    .h_full()
                                    .bg(colors.accent),
                            );
                        }
                        Some(
                            element
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h_full()
                                        .flex()
                                        .items_center()
                                        .pl(px(6.))
                                        .pr(px(6.))
                                        .when_some(line_background, |this, background| {
                                            this.bg(background)
                                        })
                                        .text_color(colors.text)
                                        .child(styled_diff_text(
                                            &row.text,
                                            &row.emphasis,
                                            &[],
                                            colors,
                                            strong,
                                        )),
                                )
                                .into_any_element(),
                        )
                    }
                }
            })
            .collect()
    }

    /// Rows of a conflicted file: line number, then the text, with the marker
    /// lines tinted as a warning and the two sides like removed / added lines.
    fn render_conflict_rows(
        &mut self,
        data: Arc<ConflictFile>,
        range: std::ops::Range<usize>,
        row_width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        range
            .filter_map(|index| {
                let line = data.lines.get(index)?;
                let (background, color, weight) = match line.kind {
                    ConflictKind::Marker => (
                        Some(colors.warning.opacity(0.18)),
                        colors.warning,
                        FontWeight::SEMIBOLD,
                    ),
                    ConflictKind::Ours => {
                        (Some(colors.diff_del_bg), colors.text, FontWeight::NORMAL)
                    }
                    ConflictKind::Theirs => {
                        (Some(colors.diff_add_bg), colors.text, FontWeight::NORMAL)
                    }
                    ConflictKind::Plain => (None, colors.text, FontWeight::NORMAL),
                };
                Some(
                    div()
                        .id(SharedString::from(format!("changes-conflict-row-{index}")))
                        .h(px(DIFF_ROW))
                        .w(row_width)
                        .flex_none()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .child(diff_gutter(Some(index as u32 + 1), None, colors))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .flex()
                                .items_center()
                                .px(px(6.))
                                .when_some(background, |this, background| this.bg(background))
                                .text_color(color)
                                .font_weight(weight)
                                .child(line.text.clone()),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn render_split_rows(
        &mut self,
        data: Arc<ChangesDiff>,
        range: std::ops::Range<usize>,
        row_width: Pixels,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let colors = cx.theme().colors;
        let show_numbers = crate::read_settings(cx, |settings| settings.diff_line_numbers);
        let gutters = if show_numbers { 2. * DIFF_GUTTER } else { 0. };
        let half = px(((f32::from(row_width) - gutters) / 2.).max(0.));
        let highlight = Highlighted::default();
        let style = SplitStyle {
            width: row_width,
            half,
            colors,
            show_numbers,
            id_prefix: "changes-split-row",
            debug_selector: false,
            missing: colors.hover.into(),
            highlight: &highlight,
        };
        range
            .filter_map(|index| {
                let row = data.split_rows.get(index)?;
                Some(split_row(row, index, &style))
            })
            .collect()
    }

    fn render_commit_box(&mut self, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let text = self.message.read(cx).text().to_string();
        let (subject, longest_body) = message_counters(&text);
        let head = self.status().and_then(|status| status.head.clone());
        let branch = self.head_label();
        let staged = self.staged_count();
        let busy = self.busy;
        let merging = self.merging();
        let commit_label = if merging {
            ui::t!("changes.merge.commit")
        } else if self.amend {
            ui::t!("changes.commit.amend")
        } else {
            ui::i18n::t_count(
                "changes.commit.button",
                staged as u64,
                &[("branch", &branch)],
            )
        };
        let can_commit = !busy
            && !commit_label.is_empty()
            && can_commit(merging, self.amend, staged, self.conflicted_count());
        let commit_view = cx.entity();
        let amend_view = cx.entity();
        let switch = Switch::new("amend-switch")
            .label(ui::t!("changes.commit.amend_switch"))
            .checked(self.amend)
            .disabled(busy || head.is_none() || self.merge.is_some())
            .on_toggle(move |checked, _, cx| {
                amend_view.update(cx, |view, cx| view.set_amend(checked, cx));
            });
        let help = match &head {
            Some(head) => ui::t!("changes.commit.amend_help", short = head.short),
            None => ui::t!("changes.commit.amend_none"),
        };
        let guide_50 = 10. + SUBJECT_LIMIT as f32 * f32::from(self.mono_cell);
        let guide_72 = 10. + BODY_LIMIT as f32 * f32::from(self.mono_cell);
        let counter = |value: usize, limit: usize, label: SharedString| {
            div()
                .text_size(FS_XS)
                .text_color(if value > limit {
                    colors.warning
                } else {
                    colors.muted
                })
                .child(format!("{label} {value} / {limit}"))
        };
        div()
            .w_full()
            .flex_none()
            .border_t_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .p(px(12.))
            .flex()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .mb(px(4.))
                            .child(ui::t!("changes.commit.message_help")),
                    )
                    .child(
                        div()
                            .relative()
                            .child(self.message.clone())
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .bottom(px(1.))
                                    .left(px(guide_50))
                                    .w(px(1.))
                                    .bg(colors.border_strong)
                                    .opacity(0.7),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(1.))
                                    .bottom(px(1.))
                                    .left(px(guide_72))
                                    .w(px(1.))
                                    .bg(colors.border_strong),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(16.))
                            .child(counter(
                                subject,
                                SUBJECT_LIMIT,
                                ui::t!("changes.commit.subject"),
                            ))
                            .child(counter(
                                longest_body,
                                BODY_LIMIT,
                                ui::t!("changes.commit.longest_body"),
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .text_size(FS_XS)
                                    .text_color(colors.muted)
                                    .child(ui::t!(
                                        "changes.commit.hint",
                                        key = ui::kbd::platform_label("Ctrl+Enter")
                                    )),
                            ),
                    ),
            )
            .child(
                div()
                    .w(px(260.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(switch)
                            .child(div().text_size(FS_XS).text_color(colors.muted).child(help)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child({
                                let commit_view = commit_view.clone();
                                Button::primary("commit-button")
                                    .label(commit_label)
                                    .disabled(!can_commit)
                                    .on_click(move |_, window, cx| {
                                        commit_view.update(cx, |view, cx| view.commit(window, cx));
                                    })
                            })
                            .child({
                                let commit_view = commit_view.clone();
                                Button::new("commit-push-button")
                                    .label(ui::t!("changes.commit.commit_and_push"))
                                    .disabled(!can_commit)
                                    .on_click(move |_, window, cx| {
                                        commit_view.update(cx, |view, cx| {
                                            view.commit_and_push(window, cx)
                                        });
                                    })
                            }),
                    ),
            )
    }
}

/// An invisible canvas filling its parent that records the parent's painted
/// bounds in `slot` under `index`.
fn bounds_probe(
    slot: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    index: usize,
) -> impl IntoElement {
    canvas(
        |bounds, _, _| bounds,
        move |_, bounds, _, _| {
            slot.borrow_mut().insert(index, bounds);
        },
    )
    .absolute()
    .inset_0()
}

/// The texts every row of a group shares.
struct RowTips {
    stage: SharedString,
    discard: SharedString,
}

impl RowTips {
    fn new(side: Side, cx: &App) -> Self {
        let unstaged = side == Side::Unstaged;
        let stage = match (
            unstaged,
            crate::settings_ui::keybindings::key_cap(cx, "stage"),
        ) {
            (true, Some(cap)) => ui::t!("changes.row.stage_with_key", cap = cap),
            (false, Some(cap)) => ui::t!("changes.row.unstage_with_key", cap = cap),
            (true, None) => ui::t!("changes.row.stage"),
            (false, None) => ui::t!("changes.row.unstage"),
        };
        let discard = match crate::settings_ui::keybindings::key_cap(cx, "discard") {
            Some(cap) => ui::t!("changes.row.discard_with_key", cap = cap.replace(' ', "+")),
            None => ui::t!("changes.row.discard"),
        };
        Self {
            stage: stage.to_string().into(),
            discard: discard.to_string().into(),
        }
    }
}

/// The key context of a group's rows. A conflicted row also gets
/// `changes-conflict`, for the keys that open its resolve menu.
fn row_context(side: Side) -> &'static str {
    if side == Side::Conflicted {
        "changes-file changes-conflict"
    } else {
        "changes-file"
    }
}

fn side_id(side: Side) -> &'static str {
    match side {
        Side::Conflicted => "conflicted",
        Side::Unstaged => "unstaged",
        Side::Staged => "staged",
    }
}

fn conflict_width(cell: Pixels, columns: usize, pane: f32) -> Pixels {
    let text = columns as f32 * f32::from(cell) + 24.;
    px((DIFF_GUTTER + text).max(pane))
}

/// The glyph a working-tree file shows: untracked and conflicted files keep
/// git's own letters instead of the change kind.
pub(super) fn status_letter(file: &WorkingFile) -> char {
    if file.untracked {
        '?'
    } else {
        file.kind.letter()
    }
}
