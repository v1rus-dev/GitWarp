//! The "Add repository to project" dialog of a project window: a folder field
//! with Browse…, a live check of the folder (in the background) and the Add
//! button, which is enabled only for a repository that can be added.
//!
//! The classification itself is [`crate::projects::check_add_repo`]; this
//! module owns the field, the debounce and the wording.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    div, px, App, AppContext, ClickEvent, Context, Entity, FocusHandle, InteractiveElement,
    ParentElement, SharedString, Styled, Subscription, Window,
};

use ui::metrics::{FONT_MONO, FS_SM};
use ui::theme::ActiveTheme;
use ui::{
    dialog, overlay, Button, Dialog, DialogFocus, DialogHost, Icon, IconName, TextInput,
    TextInputEvent,
};

use crate::folder_picker::{pick_folder, picker_failed, Browse};
use crate::form_field::field_shell;
use crate::format::{display_path, expand_home, home_dir};
use crate::init_flow::PROBE_DEBOUNCE;
use crate::new_project_dialog::add_error_text;
use crate::projects::{canonical_root, check_add_repo, AddRepoCheck};
use crate::welcome_projects::with_projects;

/// Adds the checked repository (a canonical root) to the project.
pub(crate) type AddFn = Rc<dyn Fn(PathBuf, &mut Window, &mut App)>;

/// What is known about the folder in the field.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Folder {
    /// Nothing typed yet.
    Empty,
    /// The check is scheduled or running.
    Checking,
    Checked {
        /// The canonical folder the check was made on.
        path: PathBuf,
        check: AddRepoCheck,
    },
}

pub(crate) struct AddRepoDialog {
    layer: Option<overlay::LayerId>,
    host: Option<Entity<DialogHost>>,
    project_id: String,
    project_name: SharedString,
    home: Option<PathBuf>,
    path: Entity<TextInput>,
    /// Set while the dialog fills the field itself (Browse): the change event
    /// that follows must not restart the check with the debounce.
    ignore_change: bool,
    folder: Folder,
    /// Bumped by every change of the field: an older check's answer is dropped.
    generation: u64,
    on_add: AddFn,
    path_focus: FocusHandle,
    browse_focus: FocusHandle,
    cancel_focus: FocusHandle,
    primary_focus: FocusHandle,
    _subscription: Subscription,
}

impl AddRepoDialog {
    fn new(
        project_id: String,
        project_name: SharedString,
        on_add: AddFn,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder("~/work/my-product/tools", cx);
            input.set_font_family(FONT_MONO, cx);
            input
        });
        let path_focus = path.read(cx).focus_handle().clone();
        let subscription = cx.subscribe(&path, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed(_)) {
                this.on_text_changed(cx);
            }
        });
        Self {
            layer: None,
            host: None,
            project_id,
            project_name,
            home: home_dir(),
            path,
            ignore_change: false,
            folder: Folder::Empty,
            generation: 0,
            on_add,
            path_focus,
            browse_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            primary_focus: cx.focus_handle().tab_stop(true),
            _subscription: subscription,
        }
    }

    /// Whether the dialog's layer was closed (Esc, the scrim, Cancel).
    pub(crate) fn layer_gone(&self, window: &Window, cx: &App) -> bool {
        match self.layer {
            Some(layer) => overlay::layer_view(layer, window, cx).is_none(),
            None => true,
        }
    }

    fn text(&self, cx: &App) -> String {
        self.path.read(cx).text().trim().to_owned()
    }

    /// The canonical folder when it can be added.
    fn addable(&self) -> Option<&PathBuf> {
        match &self.folder {
            Folder::Checked {
                path,
                check: AddRepoCheck::Ok { .. },
            } => Some(path),
            _ => None,
        }
    }

    /// Whether the Add repository button is enabled.
    pub(crate) fn can_add(&self) -> bool {
        self.addable().is_some()
    }

    /// Repaints the dialog and keeps the field's error border in step.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let error = matches!(
            &self.folder,
            Folder::Checked { check, .. } if !matches!(check, AddRepoCheck::Ok { .. })
        );
        self.path.update(cx, |input, cx| input.set_error(error, cx));
        if let Some(host) = &self.host {
            host.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn on_text_changed(&mut self, cx: &mut Context<Self>) {
        if self.ignore_change {
            self.ignore_change = false;
            return;
        }
        let text = self.text(cx);
        if text.is_empty() {
            self.generation += 1;
            self.folder = Folder::Empty;
            self.refresh(cx);
        } else {
            let path = expand_home(&text, self.home.as_deref());
            self.start_check(path, true, cx);
        }
    }

    /// Fills the field from the dialog itself (Browse) and checks at once.
    pub(crate) fn set_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let label = display_path(&path, self.home.as_deref());
        if self.path.read(cx).text() != label {
            self.ignore_change = true;
            self.path.update(cx, |input, cx| input.set_text(label, cx));
        }
        self.start_check(path, false, cx);
    }

    /// The paths the project already holds.
    fn existing(&self, cx: &App) -> Vec<PathBuf> {
        let id = self.project_id.clone();
        with_projects(cx, |projects| {
            projects
                .iter()
                .find(|project| project.id == id)
                .map(|project| project.repos.iter().map(|repo| repo.path.clone()).collect())
                .unwrap_or_default()
        })
    }

    fn start_check(&mut self, path: PathBuf, debounced: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.folder = Folder::Checking;
        self.refresh(cx);
        cx.spawn(async move |this, cx| {
            if debounced {
                cx.background_executor().timer(PROBE_DEBOUNCE).await;
            }
            // A keystroke after this check was scheduled made it obsolete.
            let existing = this
                .update(cx, |dialog, cx| {
                    (dialog.generation == generation).then(|| dialog.existing(cx))
                })
                .ok()
                .flatten();
            let Some(existing) = existing else {
                return;
            };
            let (path, check) = cx
                .background_executor()
                .spawn(async move {
                    let path = canonical_root(&path);
                    // Both sides canonical: a stored path through a symlink
                    // (macOS `/var` → `/private/var`) is still a duplicate.
                    let existing: Vec<PathBuf> =
                        existing.iter().map(|known| canonical_root(known)).collect();
                    let check = check_add_repo(&existing, &path);
                    (path, check)
                })
                .await;
            this.update(cx, |dialog, cx| {
                if dialog.generation == generation {
                    dialog.folder = Folder::Checked { path, check };
                    dialog.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(ui::t!("welcome.init.open"), cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = picked.await;
            this.update_in(cx, |dialog, window, cx| match outcome {
                Browse::Picked(Some(path)) => dialog.set_folder(path, cx),
                Browse::Picked(None) | Browse::Cancelled => {}
                Browse::Failed(message) => picker_failed(message, window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }

    /// Add repository: closes the dialog and hands the folder over.
    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.addable().cloned() else {
            return;
        };
        self.close(window, cx);
        (self.on_add)(path, window, cx);
    }
}

/// Opens the dialog for the project `project_id`; the session keeps the
/// returned state alive.
pub(crate) fn open(
    project_id: String,
    project_name: SharedString,
    on_add: AddFn,
    window: &mut Window,
    cx: &mut App,
) -> Entity<AddRepoDialog> {
    let dialog = cx.new(|cx| AddRepoDialog::new(project_id, project_name, on_add, window, cx));
    let state = dialog.downgrade();
    let (layer, host) = dialog::open_with_view(window, cx, move |_, cx| match state.upgrade() {
        Some(state) => build(&state, cx),
        None => Dialog::new(ui::t!("projects.add.title")).icon(IconName::Plus),
    });
    dialog.update(cx, |dialog, _| {
        dialog.layer = Some(layer);
        dialog.host = Some(host);
    });
    dialog
}

/// The error line under the field for a folder that cannot be added.
fn error_text(folder: &Folder) -> Option<SharedString> {
    match folder {
        Folder::Checked { check, .. } if !matches!(check, AddRepoCheck::Ok { .. }) => {
            Some(add_error_text(check))
        }
        _ => None,
    }
}

fn build(state: &Entity<AddRepoDialog>, cx: &App) -> Dialog {
    let colors = cx.theme().colors;
    let dialog = state.read(cx);
    let enabled = dialog.can_add();

    let act = |f: fn(&mut AddRepoDialog, &mut Window, &mut Context<AddRepoDialog>)| {
        let state = state.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| f(dialog, window, cx));
        }
    };

    let control = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(div().flex_1().min_w_0().child(dialog.path.clone()))
        .child(
            Button::new("add-repo-browse")
                .label(ui::t!("projects.new.browse"))
                .focus_handle(dialog.browse_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.browse(window, cx))),
        );
    let found = match &dialog.folder {
        Folder::Checked {
            check: AddRepoCheck::Ok { branch, .. },
            ..
        } => Some(branch.clone()),
        _ => None,
    };
    let help = found
        .is_none()
        .then(|| ui::t!("projects.add.help", project = dialog.project_name.clone()));
    let mut field = field_shell(
        ui::t!("projects.add.label"),
        false,
        Some(control),
        error_text(&dialog.folder),
        help,
        colors,
    );
    if let Some(branch) = found {
        let text: SharedString = match branch {
            Some(branch) => ui::t!("projects.add.found", branch = branch),
            None => ui::t!("projects.add.found_plain"),
        };
        field = field.child(
            div()
                .debug_selector(|| "add-repo-found".to_owned())
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(FS_SM)
                .text_color(colors.text)
                .child(
                    Icon::new(IconName::Check)
                        .size(px(12.))
                        .color(colors.success),
                )
                .child(text),
        );
    }

    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("add-repo-cancel")
                .label(ui::t!("dialogs.common.cancel"))
                .min_width(px(72.))
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.close(window, cx))),
        )
        .child(
            Button::primary("add-repo-primary")
                .label(ui::t!("projects.add.primary"))
                .min_width(px(72.))
                .disabled(!enabled)
                .focus_handle(dialog.primary_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.submit(window, cx))),
        );
    let on_default = {
        let state = state.clone();
        move |window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.submit(window, cx));
        }
    };
    Dialog::new(ui::t!("projects.add.title"))
        .icon(IconName::Plus)
        .width(px(520.))
        .compact_body()
        .body(field)
        .footer(footer)
        .focus_order(vec![
            DialogFocus::input(dialog.path_focus.clone()),
            DialogFocus::control(dialog.browse_focus.clone()),
            DialogFocus::control(dialog.cancel_focus.clone()),
            DialogFocus::control(dialog.primary_focus.clone()),
        ])
        .autofocus(dialog.path_focus.clone())
        .default_button(dialog.primary_focus.clone())
        .on_default(on_default)
}
