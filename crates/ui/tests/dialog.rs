//! Dialog lifetime and initial focus.

use gpui::{
    div, point, prelude::*, px, Context, Entity, FocusHandle, IntoElement, KeyUpEvent, Keystroke,
    Modifiers, Render, TestAppContext, VisualTestContext, WeakEntity, Window,
};

use ui::{actions, dialog, focus, overlay, Button, Dialog, DialogFocus, TextInput};

struct Root {
    other: FocusHandle,
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = div()
            .size_full()
            .relative()
            .child(div().size(px(10.)).track_focus(&self.other));
        let content = focus::track_pointer(actions::tab_navigation(content));
        content.child(overlay::render_overlays(window, cx))
    }
}

/// What a dialog's handlers keep alive.
struct State {
    input: Entity<TextInput>,
    cancel: FocusHandle,
}

fn start(cx: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    cx.update(ui::init).expect("ui::init");
    let (root, cx) = cx.add_window_view(|_, cx| Root {
        other: cx.focus_handle(),
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (root, cx)
}

/// Opens a dialog that is the only owner of its state: the builder and the
/// handlers it creates hold it strongly.
fn open(
    window: &mut Window,
    cx: &mut gpui::App,
    busy: bool,
) -> (overlay::LayerId, WeakEntity<State>) {
    let input = cx.new(|cx| TextInput::new(window, cx));
    let state = cx.new(|cx| State {
        input,
        cancel: cx.focus_handle().tab_stop(true),
    });
    let weak = state.downgrade();
    let layer = dialog::open(window, cx, move |_, cx| {
        let input = state.read(cx).input.clone();
        let cancel = state.read(cx).cancel.clone();
        let input_focus = input.read(cx).focus_handle().clone();
        let clicked = state.clone();
        let default = state.clone();
        Dialog::new("Secret")
            .body(input)
            .footer(
                Button::new("cancel")
                    .label("Cancel")
                    .focus_handle(cancel.clone())
                    .on_click(move |_, _, cx| clicked.update(cx, |_, cx| cx.notify())),
            )
            .focus_order([
                DialogFocus::input(input_focus.clone()),
                DialogFocus::control(cancel),
            ])
            .autofocus(input_focus)
            .on_default(move |_, cx| default.update(cx, |_, cx| cx.notify()))
            .busy(busy)
    });
    (layer, weak)
}

fn released(state: &WeakEntity<State>, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(|_, _| state.upgrade().is_none())
}

fn input_focus(state: &WeakEntity<State>, cx: &mut VisualTestContext) -> FocusHandle {
    cx.update(|_, cx| {
        let input = state.upgrade().expect("state").read(cx).input.clone();
        input.read(cx).focus_handle().clone()
    })
}

fn layers(cx: &mut VisualTestContext) -> usize {
    cx.update(|window, cx| overlay::layer_count(window, cx))
}

#[gpui::test]
fn a_drawn_dialog_releases_its_state_when_closed(cx: &mut TestAppContext) {
    let (_, cx) = start(cx);
    let (layer, state) = cx.update(|window, cx| open(window, cx, false));
    cx.run_until_parked();
    assert!(!released(&state, cx));

    cx.update(|window, cx| dialog::close(layer, window, cx));
    assert!(released(&state, cx));
}

#[gpui::test]
fn a_dialog_closed_before_its_first_draw_releases_its_state(cx: &mut TestAppContext) {
    let (_, cx) = start(cx);
    let state = cx.update(|window, cx| {
        let (layer, state) = open(window, cx, false);
        dialog::close(layer, window, cx);
        state
    });
    assert!(released(&state, cx));
}

#[gpui::test]
fn the_first_frame_focuses_the_autofocus_input(cx: &mut TestAppContext) {
    let (_, cx) = start(cx);
    let (_, state) = cx.update(|window, cx| open(window, cx, false));
    cx.run_until_parked();

    let focus = input_focus(&state, cx);
    assert!(cx.update(|window, _| focus.is_focused(window)));
    cx.simulate_input("hunter2");
    let text = cx.update(|_, cx| {
        let input = state.upgrade().expect("state").read(cx).input.clone();
        input.read(cx).text().to_owned()
    });
    assert_eq!(text, "hunter2");
}

#[gpui::test]
fn focus_set_by_the_caller_before_the_first_frame_stays(cx: &mut TestAppContext) {
    let (_, cx) = start(cx);
    let (state, cancel) = cx.update(|window, cx| {
        let (_, state) = open(window, cx, false);
        let cancel = state.upgrade().expect("state").read(cx).cancel.clone();
        window.focus(&cancel, cx);
        (state, cancel)
    });
    cx.run_until_parked();
    assert!(cx.update(|window, _| cancel.is_focused(window)));
    drop(state);
}

#[gpui::test]
fn a_dialog_covered_before_its_first_draw_still_gets_initial_focus(cx: &mut TestAppContext) {
    let (_, cx) = start(cx);
    let (below, above) = cx.update(|window, cx| {
        let (_, below) = open(window, cx, false);
        let (above, _) = open(window, cx, false);
        (below, above)
    });
    cx.run_until_parked();

    cx.update(|window, cx| dialog::close(above, window, cx));
    cx.run_until_parked();
    let focus = input_focus(&below, cx);
    assert!(cx.update(|window, _| focus.is_focused(window)));
}

#[gpui::test]
fn a_click_outside_closes_only_an_idle_dialog(cx: &mut TestAppContext) {
    let (root, cx) = start(cx);
    for (busy, left) in [(false, 0), (true, 1)] {
        let (layer, _) = cx.update(|window, cx| open(window, cx, busy));
        cx.run_until_parked();
        cx.simulate_click(point(px(5.), px(5.)), Modifiers::default());
        cx.run_until_parked();
        assert_eq!(layers(cx), left, "busy: {busy}");
        cx.update(|window, cx| dialog::close(layer, window, cx));
    }
    drop(root);
}

#[gpui::test]
fn escape_and_the_focus_restore_work_after_the_first_frame(cx: &mut TestAppContext) {
    let (root, cx) = start(cx);
    let other = cx.read(|cx| root.read(cx).other.clone());
    cx.update(|window, cx| window.focus(&other, cx));
    let (_, state) = cx.update(|window, cx| open(window, cx, false));
    cx.run_until_parked();

    cx.simulate_keystrokes("escape");
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("escape").expect("valid keystroke"),
    });
    assert_eq!(layers(cx), 0);
    assert!(cx.update(|window, _| other.is_focused(window)));
    assert!(released(&state, cx));
}
