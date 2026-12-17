//! The Details dialog of a finished bulk run: one row per repository with
//! what became of it, and Retry failed.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, App, ClickEvent, FontWeight, InteractiveElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window,
};

use ui::metrics::{FS_BASE, FS_SM, R_MD};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{dialog, overlay, Button, Dialog, DialogFocus, Icon, IconName};

use crate::project_bulk::{BulkKind, RepoOutcome};
use crate::project_panel::CallbackFn;

/// The icon and its colour for what became of a repository.
fn outcome_icon(outcome: &RepoOutcome, colors: ThemeColors) -> (IconName, gpui::Hsla) {
    match outcome {
        RepoOutcome::Ok(_) => (IconName::Check, colors.success),
        RepoOutcome::UpToDate(_) => (IconName::Check, colors.muted),
        RepoOutcome::Skipped(_) => (IconName::Info, colors.warning),
        RepoOutcome::Failed(_) => (IconName::Err, colors.error),
    }
}

/// Opens the dialog over `rows` (name, outcome). `retry` runs after the dialog
/// closed, when Retry failed is pressed.
pub(crate) fn open(
    kind: BulkKind,
    rows: Vec<(SharedString, RepoOutcome)>,
    retry: CallbackFn,
    window: &mut Window,
    cx: &mut App,
) {
    let close_focus = cx.focus_handle().tab_stop(true);
    let retry_focus = cx.focus_handle().tab_stop(true);
    let layer: Rc<Cell<Option<overlay::LayerId>>> = Rc::new(Cell::new(None));
    let layer_for_build = layer.clone();
    let id = dialog::open(window, cx, move |_, cx| {
        build(
            kind,
            &rows,
            &retry,
            &layer_for_build,
            &close_focus,
            &retry_focus,
            cx,
        )
    });
    layer.set(Some(id));
}

fn build(
    kind: BulkKind,
    rows: &[(SharedString, RepoOutcome)],
    retry: &CallbackFn,
    layer: &Rc<Cell<Option<overlay::LayerId>>>,
    close_focus: &gpui::FocusHandle,
    retry_focus: &gpui::FocusHandle,
    cx: &App,
) -> Dialog {
    let colors = cx.theme().colors;
    let any_failed = rows.iter().any(|(_, outcome)| outcome.is_failed());

    let list_rows = rows.iter().enumerate().map(|(index, (name, outcome))| {
        let (icon, color) = outcome_icon(outcome, colors);
        div()
            .flex()
            .items_start()
            .gap(px(10.))
            .px(px(10.))
            .py(px(6.))
            .when(index + 1 < rows.len(), |row| {
                row.border_b_1().border_color(colors.border)
            })
            .child(
                div()
                    .w(px(16.))
                    .h(px(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(Icon::new(icon).size(px(14.)).color(color)),
            )
            .child(
                div()
                    .w(px(80.))
                    .flex_none()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .child(name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(colors.muted)
                    .whitespace_normal()
                    .child(outcome.message().to_owned()),
            )
    });
    let list = div()
        .id("bulk-details-list")
        .max_h(px(320.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .border_1()
        .border_color(colors.border)
        .rounded(R_MD)
        .bg(colors.surface)
        .text_size(FS_BASE)
        .children(list_rows);
    let body = div().flex().flex_col().gap(px(12.)).child(list).child(
        div()
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(ui::t!("projects.bulk.results_note")),
    );

    let close = {
        let layer = layer.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            if let Some(id) = layer.take() {
                dialog::close(id, window, cx);
            }
        }
    };
    let retry_click = {
        let layer = layer.clone();
        let retry = retry.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            if let Some(id) = layer.take() {
                dialog::close(id, window, cx);
            }
            retry(window, cx);
        }
    };
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("bulk-details-close")
                .label(ui::t!("projects.bulk.close"))
                .min_width(px(72.))
                .focus_handle(close_focus.clone())
                .on_click(close),
        )
        .child(
            Button::primary("bulk-details-retry")
                .icon(IconName::Fetch)
                .label(ui::t!("projects.bulk.retry"))
                .disabled(!any_failed)
                .focus_handle(retry_focus.clone())
                .on_click(retry_click),
        );

    Dialog::new(ui::t!("projects.bulk.results_title", past = kind.past()))
        .icon(IconName::Tasklist)
        .width(px(520.))
        .compact_body()
        .body(body)
        .footer(footer)
        .focus_order(vec![
            DialogFocus::control(close_focus.clone()),
            DialogFocus::control(retry_focus.clone()),
        ])
        .autofocus(close_focus.clone())
        .default_button(close_focus.clone())
}
