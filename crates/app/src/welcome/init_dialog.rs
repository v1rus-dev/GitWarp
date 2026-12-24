//! The Initialize dialog: its state and what it draws.

use std::path::PathBuf;

use gpui::{
    div, px, App, AppContext, ClickEvent, Context, Entity, FocusHandle, ParentElement,
    SharedString, Styled, Subscription, WeakEntity, Window,
};

use ui::metrics::{FONT_MONO, FS_SM};
use ui::theme::ActiveTheme;
use ui::{
    dialog, overlay, Banner, BannerKind, Button, Checkbox, Dialog, DialogFocus, DialogHost,
    IconName, TextInput, TextInputEvent,
};

use crate::folder_picker::{pick_folder, picker_failed, Browse};
use crate::format::{display_path, expand_home};
use crate::init_flow::{banner_body, details, DialogKind, InitFlow, StatusKind};

use super::{ClickAction, ToggleAction, WelcomeView};

/// The Initialize dialog's state. The dialog builder reads it on every frame,
/// so the flow's busy, error and probe state take effect at once.
pub(super) struct InitDialog {
    pub(super) layer: Option<overlay::LayerId>,
    pub(super) host: Option<Entity<DialogHost>>,
    /// The shared probe and initialize flow (also used by the Open dialog).
    pub(super) flow: Entity<InitFlow>,
    pub(super) folder: Entity<TextInput>,
    branch: Entity<TextInput>,
    home: Option<PathBuf>,
    /// Set while the dialog fills the field itself: the change event that
    /// queues behind it must not restart the probe with the debounce.
    pub(super) ignore_change: bool,
    folder_focus: FocusHandle,
    branch_focus: FocusHandle,
    browse_focus: FocusHandle,
    checkbox_focus: FocusHandle,
    cancel_focus: FocusHandle,
    pub(super) init_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    _flow_observer: Subscription,
}

impl InitDialog {
    pub(super) fn new(
        flow: Entity<InitFlow>,
        home: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let folder = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder("~/develop/new-project", cx);
            input.set_font_family(FONT_MONO, cx);
            input
        });
        let branch = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder("main", cx);
            input.set_text("main", cx);
            input.set_font_family(FONT_MONO, cx);
            input
        });
        let folder_focus = folder.read(cx).focus_handle().clone();
        let branch_focus = branch.read(cx).focus_handle().clone();
        let subscriptions = vec![
            cx.subscribe(&folder, |this, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed(_)) {
                    this.probe_folder(cx);
                }
            }),
            cx.subscribe(&branch, |this, _, _: &TextInputEvent, cx| {
                this.sync_error_border(cx);
                this.notify_host(cx);
                cx.notify();
            }),
        ];
        let flow_observer = cx.observe(&flow, |this, _, cx| {
            this.sync_error_border(cx);
            this.sync_busy(cx);
            this.notify_host(cx);
            cx.notify();
        });

        Self {
            layer: None,
            host: None,
            flow,
            folder,
            branch,
            home,
            ignore_change: false,
            folder_focus,
            branch_focus,
            browse_focus: cx.focus_handle().tab_stop(true),
            checkbox_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            init_focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
            _flow_observer: flow_observer,
        }
    }

    pub(super) fn spec(&self, cx: &App) -> crate::init_flow::StatusSpec {
        let empty = self.folder.read(cx).text().trim().is_empty();
        let branch_blank = self.branch.read(cx).text().trim().is_empty();
        self.flow
            .read(cx)
            .spec(DialogKind::Initialize, empty, branch_blank)
    }

    fn notify_host(&self, cx: &mut App) {
        if let Some(host) = &self.host {
            host.update(cx, |_, cx| cx.notify());
        }
    }

    /// Probes the typed folder, one debounce after the last keystroke.
    fn probe_folder(&mut self, cx: &mut Context<Self>) {
        if self.ignore_change {
            // The dialog filled the field and probed at once already.
            self.ignore_change = false;
            return;
        }
        let text = self.folder.read(cx).text().trim().to_owned();
        if text.is_empty() {
            self.flow.update(cx, |flow, cx| flow.reset(cx));
        } else {
            let path = expand_home(&text, self.home.as_deref());
            self.flow.update(cx, |flow, cx| flow.probe(path, true, cx));
        }
        self.sync_error_border(cx);
        cx.notify();
    }

    /// A blank default branch keeps the primary disabled and marks the field.
    fn sync_error_border(&mut self, cx: &mut Context<Self>) {
        let empty = self.folder.read(cx).text().trim().is_empty();
        let blank = self.branch.read(cx).text().trim().is_empty();
        let error = self
            .flow
            .read(cx)
            .spec(DialogKind::Initialize, empty, blank)
            .kind
            == StatusKind::Plain
            && blank;
        self.branch
            .update(cx, |input, cx| input.set_error(error, cx));
    }

    /// The folder and branch fields are read-only while `git init` runs, so
    /// the path the init started with cannot change under it.
    fn sync_busy(&self, cx: &mut Context<Self>) {
        let busy = self.flow.read(cx).busy();
        self.folder
            .update(cx, |input, cx| input.set_disabled(busy, cx));
        self.branch
            .update(cx, |input, cx| input.set_disabled(busy, cx));
    }

    /// The primary button and Enter: open the repository the folder already
    /// belongs to, or initialize a plain folder.
    pub(super) fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow.read(cx).busy() {
            return;
        }
        let spec = self.spec(cx);
        if !spec.enabled {
            return;
        }
        match spec.kind {
            StatusKind::Repo | StatusKind::Nested => {
                let root = match self.flow.read(cx).result() {
                    Some(Ok(git_core::FolderProbe::Repo { root, .. }))
                    | Some(Ok(git_core::FolderProbe::Nested { root })) => root.clone(),
                    _ => return,
                };
                self.flow
                    .update(cx, |flow, cx| flow.open_root(root, window, cx));
            }
            StatusKind::Plain => {
                let text = self.folder.read(cx).text().trim().to_owned();
                if text.is_empty() {
                    return;
                }
                let path = expand_home(&text, self.home.as_deref());
                let branch_text = self.branch.read(cx).text().trim().to_owned();
                let branch = (!branch_text.is_empty()).then_some(branch_text);
                self.flow
                    .update(cx, |flow, cx| flow.start_init(path, branch, window, cx));
            }
            _ => {}
        }
    }

    /// Fills the field from the dialog itself. The input still queues a
    /// change event for it; `ignore_change` keeps that from restarting the
    /// probe with the debounce, because the caller probes at once.
    fn set_folder_text(&mut self, label: String, cx: &mut Context<Self>) {
        if self.folder.read(cx).text() == label {
            return;
        }
        self.ignore_change = true;
        self.folder
            .update(cx, |input, cx| input.set_text(label, cx));
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let home = self.home.clone();
        let picked = pick_folder(ui::t!("welcome.init.picker_prompt"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = picked.await;
            this.update_in(cx, |dialog, window, cx| {
                dialog.finish_browse(outcome, home, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_browse(
        &mut self,
        outcome: Browse,
        home: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A picker that was already open when `git init` started must not
        // change the folder the init is running for.
        if self.flow.read(cx).busy() {
            return;
        }
        match outcome {
            Browse::Picked(Some(path)) => {
                let label = display_path(&path, home.as_deref());
                self.set_folder_text(label, cx);
                // The picker is an explicit choice: probe at once.
                self.flow.update(cx, |flow, cx| flow.probe(path, false, cx));
                self.notify_host(cx);
                cx.notify();
            }
            Browse::Picked(None) | Browse::Cancelled => {}
            Browse::Failed(message) => {
                picker_failed(message, window, cx);
            }
        }
    }

    pub(super) fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }
}

/// Builds the Initialize dialog from its state. The builder runs on every
/// frame, so it only reads state that already exists.
pub(super) fn build_init_dialog(
    state: &Entity<InitDialog>,
    view: &WeakEntity<WelcomeView>,
    cx: &App,
) -> Dialog {
    let dialog = state.read(cx);
    let colors = cx.theme().colors;
    let flow = dialog.flow.read(cx);
    let spec = dialog.spec(cx);
    let busy = flow.busy();
    let initial_commit = flow.initial_commit();
    let error = flow.error().cloned();

    let browse: ClickAction = {
        let state = state.clone();
        Box::new(move |_, window, cx| {
            state.update(cx, |dialog, cx| dialog.browse(window, cx));
        })
    };
    let toggle: ToggleAction = {
        let state = state.clone();
        Box::new(move |next, _, cx| {
            state.update(cx, |dialog, cx| {
                dialog
                    .flow
                    .update(cx, |flow, cx| flow.set_initial_commit(next, cx));
                dialog.notify_host(cx);
            });
        })
    };
    let activate = {
        let state = state.clone();
        move |window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.activate(window, cx));
        }
    };
    let cancel = {
        let state = state.clone();
        let view = view.clone();
        move |window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.close(window, cx));
            view.update(cx, |view, cx| {
                view.dialog = None;
                cx.notify();
            })
            .ok();
        }
    };
    let on_initialize = {
        let activate = activate.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| activate(window, cx)
    };

    let label = |text: SharedString| div().text_size(FS_SM).text_color(colors.muted).child(text);

    let mut status = div().flex().flex_col().gap(px(8.));
    let mut has_status = false;
    if let Some((kind, title)) = spec.banner {
        let mut banner = Banner::new(kind, title);
        if let Some(body) = banner_body(flow, DialogKind::Initialize) {
            banner = banner.body(body);
        }
        status = status.child(banner);
        has_status = true;
    }
    if let Some(extra) = details(flow, dialog.home.as_deref(), colors) {
        status = status.child(extra);
        has_status = true;
    }
    if let Some(error) = error {
        status = status
            .child(Banner::new(BannerKind::Error, ui::t!("welcome.open.init_failed")).body(error));
        has_status = true;
    }

    let mut body = div().flex().flex_col().gap(px(16.)).child(
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(label(ui::t!("welcome.open.folder")))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(dialog.folder.clone()))
                    .child(
                        Button::new("init-browse")
                            .label(ui::t!("welcome.open.browse"))
                            .icon(IconName::Folder)
                            .disabled(busy)
                            .focus_handle(dialog.browse_focus.clone())
                            .on_click(browse),
                    ),
            ),
    );
    if has_status {
        body = body.child(status);
    }
    body = body
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(label(ui::t!("welcome.init.default_branch")))
                .child(dialog.branch.clone()),
        )
        .child(
            Checkbox::new("init-initial-commit")
                .label(ui::t!("welcome.init.initial_commit"))
                .checked(initial_commit)
                .disabled(busy)
                .focus_handle(dialog.checkbox_focus.clone())
                .on_toggle(toggle),
        );

    let primary_enabled = spec.enabled && !busy;
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("init-cancel")
                .label(ui::t!("welcome.common.cancel"))
                .min_width(px(72.))
                .disabled(busy)
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(move |_, window, cx| cancel(window, cx)),
        )
        .child(
            Button::primary("init-initialize")
                .label(spec.primary)
                .min_width(px(88.))
                .disabled(!primary_enabled)
                .focus_handle(dialog.init_focus.clone())
                .on_click(on_initialize),
        );

    let focus_order = vec![
        DialogFocus::input(dialog.folder_focus.clone()),
        DialogFocus::control(dialog.browse_focus.clone()),
        DialogFocus::input(dialog.branch_focus.clone()),
        DialogFocus::control(dialog.checkbox_focus.clone()),
        DialogFocus::control(dialog.cancel_focus.clone()),
        DialogFocus::control(dialog.init_focus.clone()),
    ];

    let mut panel = Dialog::new(ui::t!("welcome.init.title"))
        .body(body)
        .footer(footer)
        .width(px(520.))
        .busy(busy)
        .focus_order(focus_order)
        .autofocus(dialog.folder_focus.clone())
        .default_button(dialog.init_focus.clone())
        .on_default(activate);
    if let Some(hint) = spec.hint {
        panel = panel.hint(hint);
    }
    panel
}
