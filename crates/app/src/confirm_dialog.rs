//! A small destructive-action confirmation, used by the remote branch delete.

use std::rc::Rc;

use gpui::{
    div, px, App, AppContext, ClickEvent, Context, Entity, ParentElement, SharedString, Styled,
    Window,
};

use ui::theme::ActiveTheme;
use ui::{dialog, overlay, Button, Dialog, DialogFocus, IconName};

type ConfirmAction = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct ConfirmDialog {
    layer: Option<overlay::LayerId>,
    title: SharedString,
    body: SharedString,
    primary: SharedString,
    danger: bool,
    action: ConfirmAction,
    cancel_focus: gpui::FocusHandle,
    primary_focus: gpui::FocusHandle,
}

impl ConfirmDialog {
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
        let action = self.action.clone();
        action(window, cx);
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }
}

/// Opens a modal with a danger-styled primary button. `action` runs after the
/// dialog closes.
pub(crate) fn open(
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    primary: impl Into<SharedString>,
    action: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConfirmDialog> {
    open_styled(true, title, body, primary, action, window, cx)
}

/// Like [`open`], for an action that is not destructive: the primary button
/// keeps the regular accent style.
pub(crate) fn open_neutral(
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    primary: impl Into<SharedString>,
    action: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConfirmDialog> {
    open_styled(false, title, body, primary, action, window, cx)
}

fn open_styled(
    danger: bool,
    title: impl Into<SharedString>,
    body: impl Into<SharedString>,
    primary: impl Into<SharedString>,
    action: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ConfirmDialog> {
    let dialog = cx.new(|cx| ConfirmDialog {
        layer: None,
        title: title.into(),
        body: body.into(),
        primary: primary.into(),
        danger,
        action: Rc::new(action),
        cancel_focus: cx.focus_handle().tab_stop(true),
        primary_focus: cx.focus_handle().tab_stop(true),
    });
    // The dialog host owns the state: callers do not have to store the returned
    // entity for it to survive until the dialog closes.
    let state = dialog.clone();
    let layer = dialog::open(window, cx, move |_, cx| build(&state, cx));
    dialog.update(cx, |dialog, _| dialog.layer = Some(layer));
    #[cfg(test)]
    LAST_OPENED.with(|last| *last.borrow_mut() = Some(dialog.downgrade()));
    dialog
}

#[cfg(test)]
thread_local! {
    static LAST_OPENED: std::cell::RefCell<Option<gpui::WeakEntity<ConfirmDialog>>> =
        const { std::cell::RefCell::new(None) };
}

/// Presses the primary button of the dialog opened last on this thread, for
/// tests whose window does not render the overlay layer.
#[cfg(test)]
pub(crate) fn confirm_last_for_test(window: &mut Window, cx: &mut App) {
    let dialog = LAST_OPENED
        .with(|last| last.borrow_mut().take())
        .and_then(|dialog| dialog.upgrade())
        .expect("a confirm dialog was opened");
    dialog.update(cx, |dialog, cx| dialog.confirm(window, cx));
}

fn build(state: &Entity<ConfirmDialog>, cx: &App) -> Dialog {
    let colors = cx.theme().colors;
    let dialog = state.read(cx);

    let cancel = {
        let state = state.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.cancel(window, cx));
        }
    };
    let confirm = {
        let state = state.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.confirm(window, cx));
        }
    };

    let body = div().text_color(colors.text).child(dialog.body.clone());

    let primary_button = if dialog.danger {
        Button::danger("confirm-primary")
    } else {
        Button::primary("confirm-primary")
    };
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("confirm-cancel")
                .label(ui::t!("dialogs.common.cancel"))
                .min_width(px(72.))
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(cancel),
        )
        .child(
            primary_button
                .label(dialog.primary.clone())
                .min_width(px(96.))
                .focus_handle(dialog.primary_focus.clone())
                .on_click(confirm),
        );

    Dialog::new(dialog.title.clone())
        .icon(if dialog.danger {
            IconName::Warn
        } else {
            IconName::Info
        })
        .width(px(440.))
        .compact_body()
        .body(body)
        .footer(footer)
        .focus_order(vec![
            DialogFocus::control(dialog.cancel_focus.clone()),
            DialogFocus::control(dialog.primary_focus.clone()),
        ])
        .autofocus(dialog.cancel_focus.clone())
        .default_button(dialog.primary_focus.clone())
        .default_danger(dialog.danger)
}

#[cfg(test)]
mod tests {
    use gpui::{KeyUpEvent, Keystroke, TestAppContext};

    use super::*;
    use crate::test_support::{git, open_workspace, seed_no_projects};

    #[gpui::test]
    fn a_closed_dialog_is_released(cx: &mut TestAppContext) {
        seed_no_projects(cx);
        let (mut cx, _workspace) = open_workspace(git(), cx);

        for key in ["escape", "enter"] {
            // The returned entity is dropped at once, as the app's callers do.
            let dialog = cx.update(|window, cx| {
                open("Delete", "Really?", "Delete", |_, _| {}, window, cx).downgrade()
            });
            cx.run_until_parked();
            assert!(cx.update(|_, _| dialog.upgrade().is_some()), "{key}");

            if key == "enter" {
                let cancel = dialog
                    .read_with(&cx, |dialog, _| dialog.cancel_focus.clone())
                    .expect("an open dialog");
                cx.update(|window, cx| window.focus(&cancel, cx));
                cx.run_until_parked();
            }
            cx.simulate_keystrokes(key);
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).expect("valid keystroke"),
            });
            cx.run_until_parked();

            assert!(cx.update(|_, _| dialog.upgrade().is_none()), "{key}");
        }
    }
}
