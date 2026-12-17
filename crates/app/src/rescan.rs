//! Rescanning a project's folder: the background scan and the "New
//! repositories found" dialog behind the banner's Add button.
//!
//! What counts as new ([`crate::projects::rescan_diff`]) and the banner itself
//! ([`crate::project_panel`]) live elsewhere; the session ties them together.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    div, px, App, AppContext, ClickEvent, Context, Entity, FocusHandle, ParentElement,
    SharedString, Styled, Window,
};

use git_core::{FoundRepo, ScanOptions};
use ui::theme::ActiveTheme;
use ui::{dialog, overlay, Button, Dialog, DialogFocus, DialogHost, IconName};

use crate::new_project_dialog::{checklist, ChecklistRow, ToggleFn};
use crate::projects::canonical_root;
use crate::workspace::repo_name;

/// What the background scan of the project's folder returned.
pub(crate) enum Scanned {
    /// The folder is gone.
    Missing,
    /// The repositories below it (none when the folder is itself one);
    /// `truncated` when the scan stopped early and may have missed some.
    Repos {
        repos: Vec<FoundRepo>,
        truncated: bool,
    },
}

/// Scans `folder` for repositories; runs off the UI thread.
pub(crate) fn scan(folder: &Path) -> Scanned {
    if !folder.is_dir() {
        return Scanned::Missing;
    }
    let root = canonical_root(folder);
    let found = git_core::find_repositories(&root, &ScanOptions::default());
    Scanned::Repos {
        repos: found.repos,
        truncated: found.truncated,
    }
}

/// Adds the ticked repositories to the project.
pub(crate) type AddManyFn = Rc<dyn Fn(Vec<PathBuf>, &mut Window, &mut App)>;

struct Row {
    path: PathBuf,
    name: SharedString,
    /// Relative to the project's folder.
    rel: SharedString,
    branch: Option<SharedString>,
    checked: bool,
    focus: FocusHandle,
}

pub(crate) struct NewFoundDialog {
    layer: Option<overlay::LayerId>,
    host: Option<Entity<DialogHost>>,
    folder: SharedString,
    rows: Vec<Row>,
    on_add: AddManyFn,
    cancel_focus: FocusHandle,
    primary_focus: FocusHandle,
}

impl NewFoundDialog {
    /// Whether the dialog's layer was closed (Esc, the scrim, Cancel).
    pub(crate) fn layer_gone(&self, window: &Window, cx: &App) -> bool {
        match self.layer {
            Some(layer) => overlay::layer_view(layer, window, cx).is_none(),
            None => true,
        }
    }

    fn selected(&self) -> Vec<PathBuf> {
        self.rows
            .iter()
            .filter(|row| row.checked)
            .map(|row| row.path.clone())
            .collect()
    }

    pub(crate) fn set_checked(&mut self, index: usize, checked: bool, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.checked = checked;
        }
        if let Some(host) = &self.host {
            host.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }

    /// Add to project: closes the dialog and hands the ticked repositories over.
    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected();
        if selected.is_empty() {
            return;
        }
        self.close(window, cx);
        (self.on_add)(selected, window, cx);
    }
}

/// Opens the dialog listing `found` (all ticked), found below `folder`
/// (`folder_label` is how it is shown); the session keeps the returned state.
pub(crate) fn open(
    folder: &Path,
    folder_label: SharedString,
    found: &[FoundRepo],
    on_add: AddManyFn,
    window: &mut Window,
    cx: &mut App,
) -> Entity<NewFoundDialog> {
    let dialog = cx.new(|cx| NewFoundDialog {
        layer: None,
        host: None,
        folder: folder_label,
        rows: found
            .iter()
            .map(|repo| Row {
                name: repo_name(&repo.path),
                rel: repo
                    .path
                    .strip_prefix(folder)
                    .unwrap_or(&repo.path)
                    .display()
                    .to_string()
                    .into(),
                branch: repo.branch.clone().map(Into::into),
                path: repo.path.clone(),
                checked: true,
                focus: cx.focus_handle().tab_stop(true),
            })
            .collect(),
        on_add,
        cancel_focus: cx.focus_handle().tab_stop(true),
        primary_focus: cx.focus_handle().tab_stop(true),
    });
    let state = dialog.downgrade();
    let (layer, host) = dialog::open_with_view(window, cx, move |_, cx| match state.upgrade() {
        Some(state) => build(&state, cx),
        None => Dialog::new(ui::t!("projects.found.title")).icon(IconName::Repo),
    });
    dialog.update(cx, |dialog, _| {
        dialog.layer = Some(layer);
        dialog.host = Some(host);
    });
    dialog
}

fn build(state: &Entity<NewFoundDialog>, cx: &App) -> Dialog {
    let colors = cx.theme().colors;
    let dialog = state.read(cx);
    let selected = dialog.selected().len();

    let rows = dialog
        .rows
        .iter()
        .map(|row| ChecklistRow {
            name: row.name.clone(),
            rel: row.rel.clone(),
            branch: row.branch.clone(),
            checked: row.checked,
            focus: row.focus.clone(),
        })
        .collect();
    let toggle: ToggleFn = {
        let state = state.clone();
        Rc::new(move |index, checked, _, cx| {
            state.update(cx, |dialog, cx| dialog.set_checked(index, checked, cx));
        })
    };
    let body = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .child(ui::t!(
            "projects.found.body",
            folder = dialog.folder.clone()
        ))
        .child(checklist(rows, toggle, colors));

    let act = |f: fn(&mut NewFoundDialog, &mut Window, &mut Context<NewFoundDialog>)| {
        let state = state.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| f(dialog, window, cx));
        }
    };
    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("found-cancel")
                .label(ui::t!("dialogs.common.cancel"))
                .min_width(px(72.))
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.close(window, cx))),
        )
        .child(
            Button::primary("found-primary")
                .label(ui::t!("projects.found.primary"))
                .min_width(px(72.))
                .disabled(selected == 0)
                .focus_handle(dialog.primary_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.submit(window, cx))),
        );
    let on_default = {
        let state = state.clone();
        move |window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.submit(window, cx));
        }
    };
    let mut focus_order: Vec<DialogFocus> = dialog
        .rows
        .iter()
        .map(|row| DialogFocus::control(row.focus.clone()))
        .collect();
    focus_order.push(DialogFocus::control(dialog.cancel_focus.clone()));
    focus_order.push(DialogFocus::control(dialog.primary_focus.clone()));
    let mut panel = Dialog::new(ui::t!("projects.found.title"))
        .icon(IconName::Repo)
        .width(px(500.))
        .compact_body()
        .body(body)
        .footer(footer)
        .focus_order(focus_order)
        .default_button(dialog.primary_focus.clone())
        .on_default(on_default);
    if selected > 0 {
        panel = panel.hint(ui::i18n::t_count(
            "projects.new.selected",
            selected as u64,
            &[],
        ));
    }
    panel
}
