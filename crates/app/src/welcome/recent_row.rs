//! One row of the recent list, its icon and branch cells, and its menu.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, transparent_black, App, ClickEvent, ElementId, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, WeakEntity, Window,
};

use ui::metrics::{FONT_MONO, FS_BASE, FS_SM, MONO};
use ui::theme::ThemeColors;
use ui::{Button, ButtonSize, Chip, Icon, IconName, MenuEntry, MenuItem, Skeleton, Tooltip};

use crate::recent_state::RowState;

use super::{RecentRow, WelcomeView, BRANCH_W, REMOVE_SLOT_W, ROW_H, TIME_W};

/// Where a row stands in the list.
#[derive(Clone, Copy)]
pub(super) struct RowPlace {
    /// Part of the selection (highlighted).
    pub(super) selected: bool,
    /// The only selected row: an unavailable one shows its inline actions.
    pub(super) alone: bool,
    /// The keyboard cursor row: its remove button stays visible.
    pub(super) cursor: bool,
    /// The last row has no bottom border.
    pub(super) last: bool,
}

/// One 44px recent repository row with the design's four columns.
pub(super) fn render_recent_row(
    index: usize,
    row: &RecentRow,
    place: RowPlace,
    weak: WeakEntity<WelcomeView>,
    focus: FocusHandle,
    colors: ThemeColors,
) -> impl IntoElement {
    let RowPlace {
        selected,
        alone,
        cursor,
        last,
    } = place;
    let group = SharedString::from(format!("recent-row-group-{index}"));
    let mut element = div()
        .id(ElementId::named_usize("recent-row", index))
        .debug_selector(move || format!("recent-row-{index}"))
        .group(group.clone())
        .relative()
        .w_full()
        .h(px(ROW_H))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(12.))
        .bg(if selected {
            colors.selection
        } else {
            transparent_black()
        })
        .cursor_pointer();

    let unavailable = row.state.unavailable().cloned();
    // A selected unavailable row offers Remove and Locate… instead of the time.
    let inline = unavailable.is_some() && selected && alone;
    if let Some(tip) = row.tooltip.clone() {
        element = element.tooltip(Tooltip::text(tip));
    }

    if !last {
        element = element.border_b_1().border_color(colors.border);
    }
    if !selected {
        let hover = colors.hover;
        element = element.hover(move |style| style.bg(hover));
    }

    let weak_remove = weak.clone();
    let weak_menu = weak.clone();
    let weak_inline = weak.clone();
    element = element.on_mouse_down(MouseButton::Right, {
        let focus = focus.clone();
        move |event: &MouseDownEvent, window, cx| {
            window.focus(&focus, cx);
            let position = event.position;
            weak_menu
                .update(cx, |view, cx| {
                    view.open_row_menu(index, position, false, window, cx)
                })
                .ok();
        }
    });
    element = element.on_click(move |event: &ClickEvent, window, cx| {
        window.focus(&focus, cx);
        let modifiers = event.modifiers();
        let (toggle, range) = (modifiers.secondary(cx), modifiers.shift);
        // A double click opens; with Ctrl/Shift held it is just two selections.
        let open = event.click_count() >= 2 && !toggle && !range;
        weak.update(cx, |view, cx| {
            view.click_row(index, toggle, range, cx);
            if open {
                view.open_row(index, window, cx);
            }
        })
        .ok();
    });

    element
        .child(
            div()
                .w(px(24.))
                .flex_none()
                .flex()
                .items_center()
                .child(folder_icon(unavailable.as_ref(), selected, colors)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .font_weight(if unavailable.is_some() {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::SEMIBOLD
                        })
                        .text_size(FS_BASE)
                        .text_color(if unavailable.is_some() {
                            colors.muted
                        } else {
                            colors.text
                        })
                        .child(row.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(FONT_MONO)
                        .text_size(MONO)
                        .text_color(colors.muted)
                        .child(row.path_label.clone()),
                ),
        )
        .child(
            div()
                .w(px(BRANCH_W))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(FS_SM)
                .text_color(colors.muted)
                .child(branch_cell(index, row, unavailable.as_ref(), colors)),
        )
        .when(inline, |element| {
            element.child(inline_actions(index, row.path.clone(), weak_inline.clone()))
        })
        .when(!inline, |element| {
            element.child(
                div()
                    .w(px(TIME_W))
                    .flex_none()
                    .text_size(FS_SM)
                    .text_color(colors.muted)
                    .text_right()
                    .child(row.time.clone()),
            )
        })
        .when(!inline, |element| {
            element.child(
                // The slot is always reserved; the button shows on hover and on
                // the cursor row. Hidden by opacity, not removed, so it keeps its
                // size and never moves the columns.
                div()
                    .debug_selector(move || format!("recent-remove-{index}"))
                    .w(px(REMOVE_SLOT_W))
                    .flex_none()
                    .when(!cursor, |slot| {
                        slot.opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                    })
                    .child(
                        Button::ghost(("recent-remove", index))
                            .size(ButtonSize::Xs)
                            .icon_only(IconName::X)
                            .tooltip(ui::t!("welcome.recent.remove_tip"))
                            .on_click(move |_, window, cx| {
                                // The row behind it would otherwise treat this as a click on itself.
                                cx.stop_propagation();
                                weak_remove
                                    .update(cx, |view, cx| {
                                        let path = view.visible_paths().get(index).cloned();
                                        view.remove_paths(path.into_iter().collect(), window, cx);
                                    })
                                    .ok();
                            }),
                    ),
            )
        })
}

/// The inline actions of a selected unavailable row, in place of the time
/// and the remove slot.
fn inline_actions(index: usize, path: PathBuf, weak: WeakEntity<WelcomeView>) -> impl IntoElement {
    let locate_path = path.clone();
    let weak_locate = weak.clone();
    div()
        .w(px(TIME_W + 12. + REMOVE_SLOT_W))
        .flex_none()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(4.))
        .child(
            div()
                .debug_selector(move || format!("recent-inline-remove-{index}"))
                .child(
                    Button::new(("recent-inline-remove", index))
                        .size(ButtonSize::Small)
                        .label(ui::t!("welcome.recent.remove"))
                        .on_click(move |_, window, cx| {
                            // The row behind it would otherwise treat this as a click on itself.
                            cx.stop_propagation();
                            let paths = vec![path.clone()];
                            weak.update(cx, |view, cx| view.remove_paths(paths, window, cx))
                                .ok();
                        }),
                ),
        )
        .child(
            div()
                .debug_selector(move || format!("recent-inline-locate-{index}"))
                .child(
                    Button::ghost(("recent-inline-locate", index))
                        .size(ButtonSize::Small)
                        .label(ui::t!("welcome.recent.locate"))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let path = locate_path.clone();
                            weak_locate
                                .update(cx, |view, cx| view.locate(path, window, cx))
                                .ok();
                        }),
                ),
        )
}

/// The folder icon; an unavailable row gets a muted one with a small badge
/// (error for a missing folder, warning for the other reasons).
fn folder_icon(
    unavailable: Option<&crate::recent_state::Unavailable>,
    selected: bool,
    colors: ThemeColors,
) -> impl IntoElement {
    let Some(reason) = unavailable else {
        return div()
            .child(Icon::new(IconName::Folder).size(px(16.)).color(colors.text))
            .into_any_element();
    };
    let missing = reason.chip_kind() == ui::ChipKind::Err;
    let (tone, glyph) = if missing {
        (colors.error, IconName::X)
    } else {
        (colors.warning, IconName::Warn)
    };
    // The ring matches the row background so the badge reads as cut out.
    let ring = if selected {
        colors.selection
    } else {
        colors.bg
    };
    div()
        .relative()
        .flex()
        .child(
            Icon::new(IconName::Folder)
                .size(px(16.))
                .color(colors.muted),
        )
        .child(
            div()
                .absolute()
                .right(px(-4.))
                .bottom(px(-3.))
                .size(px(11.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(tone)
                .border_color(ring)
                .border_2()
                .child(Icon::new(glyph).size(px(7.)).color(colors.bg)),
        )
        .into_any_element()
}

/// The branch column: the branch, a chip for an unavailable row or a
/// skeleton while the row is still being checked.
fn branch_cell(
    index: usize,
    row: &RecentRow,
    unavailable: Option<&crate::recent_state::Unavailable>,
    colors: ThemeColors,
) -> gpui::AnyElement {
    match (&row.state, unavailable) {
        (_, Some(reason)) => div()
            .debug_selector(move || format!("recent-chip-{index}"))
            .child(Chip::new(("recent-chip", index), reason.chip_label()).kind(reason.chip_kind()))
            .into_any_element(),
        (RowState::Checking, None) => {
            Skeleton::new(("recent-skeleton", index), px(60.)).into_any_element()
        }
        (
            RowState::Available {
                branch: Some(branch),
            },
            None,
        ) => div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                Icon::new(IconName::Branch)
                    .size(px(12.))
                    .color(colors.muted),
            )
            .child(div().min_w_0().truncate().child(branch.clone()))
            .into_any_element(),
        _ => div().child("—").into_any_element(),
    }
}

/// What a row's context menu offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RowMenu {
    Available,
    Unavailable,
    /// Two or more selected rows: only the bulk removal.
    Many(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuCommand {
    Open,
    OpenWindow,
    Reveal,
    CopyPath,
    Locate,
    Remove,
}

/// What a menu command does when picked.
pub(super) type MenuRun = Rc<dyn Fn(&mut Window, &mut App)>;

/// The menu's rows; `run` supplies the action behind each command. The
/// commands that do not apply to an unavailable row (Open, new window,
/// Reveal) are left out, not disabled.
pub(super) fn row_menu_entries(
    kind: RowMenu,
    run: impl Fn(MenuCommand) -> MenuRun,
) -> Vec<MenuEntry> {
    let item = |label: SharedString, icon: IconName, command: MenuCommand| {
        MenuItem::new(label).icon(icon).action({
            let action = run(command);
            move |window, cx| action(window, cx)
        })
    };
    let copy = item(
        ui::t!("welcome.recent.menu.copy_path"),
        IconName::Copy,
        MenuCommand::CopyPath,
    );
    let remove = |label: SharedString| {
        MenuEntry::Item(
            item(label, IconName::Trash, MenuCommand::Remove)
                .shortcut("Del")
                .danger(),
        )
    };
    match kind {
        RowMenu::Many(n) => vec![remove(ui::i18n::t_count(
            "welcome.recent.menu.remove_n",
            n as u64,
            &[],
        ))],
        RowMenu::Unavailable => vec![
            MenuEntry::Item(item(
                ui::t!("welcome.recent.menu.locate"),
                IconName::Search,
                MenuCommand::Locate,
            )),
            MenuEntry::Item(copy),
            MenuEntry::Separator,
            remove(ui::t!("welcome.recent.menu.remove")),
        ],
        RowMenu::Available => vec![
            MenuEntry::Item(
                item(
                    ui::t!("welcome.recent.menu.open"),
                    IconName::Folder,
                    MenuCommand::Open,
                )
                .shortcut("Enter"),
            ),
            MenuEntry::Item(item(
                ui::t!("welcome.recent.menu.open_window"),
                IconName::PanelR,
                MenuCommand::OpenWindow,
            )),
            MenuEntry::Item(item(
                ui::t!("welcome.recent.menu.reveal"),
                IconName::Link,
                MenuCommand::Reveal,
            )),
            MenuEntry::Item(copy),
            MenuEntry::Separator,
            remove(ui::t!("welcome.recent.menu.remove")),
        ],
    }
}
