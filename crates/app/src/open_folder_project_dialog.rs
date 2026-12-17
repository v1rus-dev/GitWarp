//! "This folder contains N git repositories": the offer to open a folder that
//! is not a repository itself, but holds several, as one project.
//!
//! It is reached from the Open dialog (its banner's primary button) and from
//! "Open project…" ([`crate::workspace::Workspace::open_project_folder`]). The
//! scan runs before the dialog opens, so it only shows the result: the
//! checklist, the project name and the footer. The pure parts (name rules,
//! creating the record) live in [`crate::projects`]; the checklist is
//! [`crate::new_project_dialog::checklist`].

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use gpui::{
    div, px, App, AppContext, ClickEvent, Context, Entity, FocusHandle, InteractiveElement,
    ParentElement, SharedString, Styled, Subscription, WeakEntity, Window,
};

use git_core::{Error, FolderProbe, FoundRepo, Git, ScanOptions};
use ui::metrics::FS_BASE;
use ui::theme::ActiveTheme;
use ui::{
    dialog, overlay, toast, Banner, BannerKind, Button, Dialog, DialogFocus, DialogHost, IconName,
    TextInput, TextInputEvent, ToastKind,
};

use crate::format::{display_path, home_dir};
use crate::history_view::unix_now;
use crate::init_flow::ProbeError;
use crate::new_project_dialog::{
    checklist, field_shell, name_error_text, pick_head, ChecklistRow, ToggleFn,
};
use crate::projects::{
    canonical_root, create_project, default_project_name, project_for_folder,
    validate_project_name, NameError, ProjectRecord,
};
use crate::welcome_projects::with_projects;
use crate::workspace::{repo_name, Workspace};

/// The repositories found below a folder that is not a repository itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoScan {
    /// The canonical folder; it becomes the project's folder.
    pub root: PathBuf,
    pub repos: Vec<FoundRepo>,
    /// The scan hit its limit; some repositories may be missing.
    pub truncated: bool,
}

/// Scans `folder` (runs off the UI thread). `None` when the folder holds no
/// repository, or is a repository itself.
/// `cancel` set stops the walk early (the result is then `truncated`).
pub(crate) fn scan_repos(folder: &Path, cancel: Option<Arc<AtomicBool>>) -> Option<RepoScan> {
    if !folder.is_dir() {
        return None;
    }
    let root = canonical_root(folder);
    let options = ScanOptions {
        cancel,
        ..ScanOptions::default()
    };
    let result = git_core::find_repositories(&root, &options);
    if result.root_is_repo || result.repos.is_empty() {
        return None;
    }
    Some(RepoScan {
        root,
        repos: result.repos,
        truncated: result.truncated,
    })
}

/// What "Open project…" does with the picked folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderRoute {
    /// The folder of an existing project: open it (its id).
    Project(String),
    /// A repository (its root): open it as a single repository.
    Repository(PathBuf),
    /// Not a repository, but repositories lie inside: offer a project.
    Contains(RepoScan),
    /// Nothing to open.
    Nothing,
}

/// The decision: an existing project wins, then a repository, then a folder
/// that contains repositories.
pub(crate) fn route_folder(
    existing_project: Option<String>,
    repo_root: Option<PathBuf>,
    scan: Option<RepoScan>,
) -> FolderRoute {
    if let Some(id) = existing_project {
        return FolderRoute::Project(id);
    }
    if let Some(root) = repo_root {
        return FolderRoute::Repository(root);
    }
    match scan {
        Some(scan) if !scan.repos.is_empty() => FolderRoute::Contains(scan),
        _ => FolderRoute::Nothing,
    }
}

/// Decides what the picked `path` is (runs off the UI thread). `Err` is the
/// message of a git failure that leaves the question open.
pub(crate) fn classify_folder(
    git: Result<Arc<Git>, Arc<Error>>,
    projects: &[ProjectRecord],
    path: &Path,
) -> Result<FolderRoute, String> {
    let existing = project_for_folder(projects, &canonical_root(path)).map(|p| p.id.clone());
    if existing.is_some() {
        return Ok(route_folder(existing, None, None));
    }
    let message = |error: &Error| ProbeError::from_error(error).message.to_string();
    let git = git.map_err(|error| message(&error))?;
    let probe = git_core::probe_folder(git, path).map_err(|error| message(&error))?;
    let (root, scan) = match probe {
        FolderProbe::Repo { root, .. } => (Some(root), None),
        // A folder inside a repository: repositories below it (a folder of
        // clones kept inside another repo) make it a project; else the outer
        // repository is what is opened.
        FolderProbe::Nested { root } => match scan_repos(path, None) {
            Some(scan) => (None, Some(scan)),
            None => (Some(root), None),
        },
        FolderProbe::Plain => (None, scan_repos(path, None)),
        FolderProbe::Missing => (None, None),
    };
    // `canonical_root` drops the `\\?\` prefix git-core's root has on Windows.
    let root = root.map(|root| canonical_root(&root));
    Ok(route_folder(None, root, scan))
}

/// One checklist row.
struct Row {
    path: PathBuf,
    name: SharedString,
    /// Relative to the scanned folder.
    rel: SharedString,
    branch: Option<SharedString>,
    checked: bool,
    focus: FocusHandle,
}

pub(crate) struct OpenFolderProjectDialog {
    layer: Option<overlay::LayerId>,
    host: Option<Entity<DialogHost>>,
    workspace: WeakEntity<Workspace>,
    /// The canonical scanned folder, kept as the project's folder.
    folder: PathBuf,
    folder_label: SharedString,
    truncated: bool,
    rows: Vec<Row>,
    name: Entity<TextInput>,
    name_focus: FocusHandle,
    cancel_focus: FocusHandle,
    primary_focus: FocusHandle,
    _name_subscription: Subscription,
}

impl OpenFolderProjectDialog {
    fn new(
        workspace: WeakEntity<Workspace>,
        scan: RepoScan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let default_name = default_project_name(&scan.root);
        let name = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder(ui::t!("projects.name.placeholder"), cx);
            input.set_text(default_name, cx);
            input
        });
        let name_focus = name.read(cx).focus_handle().clone();
        let subscription = cx.subscribe(&name, |this, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed(_)) {
                this.refresh(cx);
            }
        });
        let rows = scan
            .repos
            .iter()
            .map(|repo| Row {
                name: repo_name(&repo.path),
                rel: repo
                    .path
                    .strip_prefix(&scan.root)
                    .unwrap_or(&repo.path)
                    .display()
                    .to_string()
                    .into(),
                branch: repo.branch.clone().map(Into::into),
                path: repo.path.clone(),
                checked: true,
                focus: cx.focus_handle().tab_stop(true),
            })
            .collect();
        Self {
            layer: None,
            host: None,
            workspace,
            folder_label: display_path(&scan.root, home_dir().as_deref()).into(),
            folder: scan.root,
            truncated: scan.truncated,
            rows,
            name,
            name_focus,
            cancel_focus: cx.focus_handle().tab_stop(true),
            primary_focus: cx.focus_handle().tab_stop(true),
            _name_subscription: subscription,
        }
    }

    /// Whether the dialog's layer was closed (Esc, the scrim, Cancel).
    pub(crate) fn layer_gone(&self, window: &Window, cx: &App) -> bool {
        match self.layer {
            Some(layer) => overlay::layer_view(layer, window, cx).is_none(),
            None => true,
        }
    }

    fn name_result(&self, cx: &App) -> Result<String, NameError> {
        let name = self.name.read(cx).text().to_owned();
        with_projects(cx, |projects| validate_project_name(projects, &name, None))
    }

    fn selected(&self) -> usize {
        self.rows.iter().filter(|row| row.checked).count()
    }

    fn can_open(&self, cx: &App) -> bool {
        self.name_result(cx).is_ok() && self.selected() > 0
    }

    /// Repaints after any state change and keeps the name field's error
    /// border in step with the name rules.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let error = self.name_result(cx).is_err();
        self.name.update(cx, |input, cx| input.set_error(error, cx));
        if let Some(host) = &self.host {
            host.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn set_checked(&mut self, index: usize, checked: bool, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(index) {
            row.checked = checked;
        }
        self.refresh(cx);
    }

    fn set_all_checked(&mut self, checked: bool, cx: &mut Context<Self>) {
        for row in &mut self.rows {
            row.checked = checked;
        }
        self.refresh(cx);
    }

    fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }

    /// Open as project: stores the record, closes the dialog and opens the
    /// project in the workspace (which leaves whatever it showed). A folder
    /// that already is a project's folder opens that project instead.
    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(name) = self.name_result(cx) else {
            return;
        };
        let repos: Vec<PathBuf> = self
            .rows
            .iter()
            .filter(|row| row.checked)
            .map(|row| row.path.clone())
            .collect();
        if repos.is_empty() {
            return;
        }
        let folder = self.folder.clone();
        let existing = with_projects(cx, |projects| {
            project_for_folder(projects, &folder).map(|project| project.id.clone())
        });
        let (id, created) = match existing {
            Some(id) => (id, false),
            None => {
                let mut stored = None;
                let now = unix_now();
                crate::update_settings(cx, |settings| {
                    stored = create_project(
                        &mut settings.projects,
                        &name,
                        Some(folder.clone()),
                        &repos,
                        now,
                    )
                    .ok();
                });
                match stored {
                    Some(id) => (id, true),
                    None => return,
                }
            }
        };
        self.close(window, cx);
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.open_project(&id, window, cx));
        }
        if created {
            toast::show(
                ToastKind::Ok,
                ui::i18n::t_count(
                    "projects.open.toast",
                    repos.len() as u64,
                    &[("name", &name)],
                ),
                window,
                cx,
            );
        }
    }
}

/// Opens the dialog for `scan`; the workspace keeps the returned state.
pub(crate) fn open(
    workspace: WeakEntity<Workspace>,
    scan: RepoScan,
    window: &mut Window,
    cx: &mut App,
) -> Entity<OpenFolderProjectDialog> {
    let count = scan.repos.len() as u64;
    let dialog = cx.new(|cx| OpenFolderProjectDialog::new(workspace, scan, window, cx));
    let state = dialog.downgrade();
    let (layer, host) = dialog::open_with_view(window, cx, move |_, cx| match state.upgrade() {
        Some(state) => build(&state, cx),
        None => {
            Dialog::new(ui::i18n::t_count("projects.open.title", count, &[])).icon(IconName::Box)
        }
    });
    dialog.update(cx, |dialog, cx| {
        dialog.layer = Some(layer);
        dialog.host = Some(host);
        dialog.refresh(cx);
    });
    dialog
}

type ClickAction = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn build(state: &Entity<OpenFolderProjectDialog>, cx: &App) -> Dialog {
    let colors = cx.theme().colors;
    let dialog = state.read(cx);
    let selected = dialog.selected();
    let enabled = dialog.can_open(cx);
    let count = dialog.rows.len() as u64;
    let name_error = match dialog.name_result(cx) {
        Err(error) => Some(name_error_text(error)),
        Ok(_) => None,
    };

    let act = |f: fn(
        &mut OpenFolderProjectDialog,
        &mut Window,
        &mut Context<OpenFolderProjectDialog>,
    )| {
        let state = state.clone();
        Box::new(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| f(dialog, window, cx));
        }) as ClickAction
    };

    // Plain text so the paragraph wraps; a mono span would not.
    let intro = div()
        .text_size(FS_BASE)
        .text_color(colors.text)
        .child(ui::t!(
            "projects.open.body",
            folder = dialog.folder_label.clone()
        ));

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
    let select_all = {
        let state = state.clone();
        Rc::new(move |checked: bool, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.set_all_checked(checked, cx));
        })
    };

    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .debug_selector(|| "open-folder-project-body".to_owned())
        .child(intro);
    if dialog.truncated {
        body = body.child(Banner::new(
            BannerKind::Warn,
            ui::t!("projects.new.truncated"),
        ));
    }
    body = body
        .child(pick_head(
            ui::t!("projects.open.list_head"),
            select_all,
            colors,
        ))
        .child(checklist(rows, toggle, colors))
        .child(field_shell(
            ui::t!("projects.open.name_label"),
            false,
            dialog.name.clone(),
            name_error,
            Some(ui::t!("projects.open.name_help")),
            colors,
        ))
        .child(
            div()
                .text_size(ui::metrics::FS_SM)
                .text_color(colors.muted)
                .child(ui::t!("projects.open.note")),
        );

    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("openfolder-cancel")
                .label(ui::t!("dialogs.common.cancel"))
                .min_width(px(72.))
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.close(window, cx))),
        )
        .child(
            Button::primary("openfolder-primary")
                .label(ui::t!("projects.open.primary"))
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
    let mut focus_order = vec![DialogFocus::input(dialog.name_focus.clone())];
    focus_order.extend(
        dialog
            .rows
            .iter()
            .map(|row| DialogFocus::control(row.focus.clone())),
    );
    focus_order.push(DialogFocus::control(dialog.cancel_focus.clone()));
    focus_order.push(DialogFocus::control(dialog.primary_focus.clone()));

    Dialog::new(ui::i18n::t_count("projects.open.title", count, &[]))
        .icon(IconName::Box)
        .width(px(540.))
        .compact_body()
        .body(body)
        .footer(footer)
        .focus_order(focus_order)
        .autofocus(dialog.name_focus.clone())
        .default_button(dialog.primary_focus.clone())
        .on_default(on_default)
        .hint(if selected > 0 {
            ui::i18n::t_count("projects.new.selected", selected as u64, &[])
        } else {
            ui::t!("projects.open.select_one")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{git, open_workspace, seed_no_projects, seed_project_in, TempFolder};

    fn scan(count: usize) -> RepoScan {
        RepoScan {
            root: PathBuf::from("/w"),
            repos: (0..count)
                .map(|n| FoundRepo {
                    path: PathBuf::from(format!("/w/r{n}")),
                    branch: None,
                })
                .collect(),
            truncated: false,
        }
    }

    #[test]
    fn routing_prefers_a_project_then_a_repository_then_the_scan() {
        let id = || Some("p1".to_owned());
        let root = || Some(PathBuf::from("/w"));
        assert_eq!(
            route_folder(id(), root(), Some(scan(2))),
            FolderRoute::Project("p1".to_owned())
        );
        assert_eq!(
            route_folder(None, root(), Some(scan(2))),
            FolderRoute::Repository(PathBuf::from("/w"))
        );
        assert_eq!(
            route_folder(None, None, Some(scan(2))),
            FolderRoute::Contains(scan(2))
        );
        assert_eq!(
            route_folder(None, None, Some(scan(0))),
            FolderRoute::Nothing
        );
        assert_eq!(route_folder(None, None, None), FolderRoute::Nothing);
    }

    #[test]
    fn classifying_a_folder_reads_the_disk() {
        let folder = TempFolder::new("classify", &["api", "web"]);
        let repo = crate::test_support::TempRepo::new("classify-repo");
        let empty = TempFolder::new("classify-empty", &[]);
        let existing = |folder: &Path| ProjectRecord {
            id: "p1".to_owned(),
            name: "x".to_owned(),
            folder: Some(folder.to_path_buf()),
            repos: Vec::new(),
            last_repo: None,
            last_opened: 0,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        };

        match classify_folder(Ok(git()), &[], folder.path()) {
            Ok(FolderRoute::Contains(found)) => {
                assert_eq!(found.root, folder.path());
                assert_eq!(found.repos.len(), 2);
            }
            other => panic!("expected Contains, got {other:?}"),
        }
        assert_eq!(
            classify_folder(Ok(git()), &[], repo.path()),
            Ok(FolderRoute::Repository(canonical_root(repo.path())))
        );
        // A folder inside a repository: the repositories below it win, else
        // the outer repository is opened.
        let outer = crate::test_support::TempRepo::new("classify-outer");
        let group = outer.path().join("group");
        for name in ["api", "web"] {
            std::fs::create_dir_all(group.join(name).join(".git")).expect("nested repository");
        }
        std::fs::create_dir_all(outer.path().join("plain")).expect("plain folder");
        match classify_folder(Ok(git()), &[], &group) {
            Ok(FolderRoute::Contains(found)) => assert_eq!(found.repos.len(), 2),
            other => panic!("expected Contains, got {other:?}"),
        }
        assert_eq!(
            classify_folder(Ok(git()), &[], &outer.path().join("plain")),
            Ok(FolderRoute::Repository(canonical_root(outer.path())))
        );
        assert_eq!(
            classify_folder(Ok(git()), &[], empty.path()),
            Ok(FolderRoute::Nothing)
        );
        assert_eq!(
            classify_folder(Ok(git()), &[], &empty.path().join("gone")),
            Ok(FolderRoute::Nothing)
        );
        assert_eq!(
            classify_folder(Ok(git()), &[existing(folder.path())], folder.path()),
            Ok(FolderRoute::Project("p1".to_owned()))
        );
    }

    fn settle(cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        cx.run_until_parked();
    }

    fn route(cx: &mut gpui::VisualTestContext, workspace: &Entity<Workspace>, path: &Path) {
        let path = path.to_path_buf();
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.route_project_folder(path, window, cx)
            })
        });
        settle(cx);
    }

    fn toasts(cx: &mut gpui::VisualTestContext) -> Vec<String> {
        cx.update(|window, cx| {
            toast::toasts(window, cx)
                .into_iter()
                .map(|toast| toast.message.to_string())
                .collect()
        })
    }

    #[gpui::test]
    fn open_project_on_a_folder_of_repositories_creates_and_opens_the_project(
        cx: &mut gpui::TestAppContext,
    ) {
        let folder = TempFolder::new("openfolder", &["api", "web"]);
        seed_no_projects(cx);
        let (mut cx, workspace) = open_workspace(git(), cx);

        route(&mut cx, &workspace, folder.path());
        assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 1);
        assert!(
            cx.debug_bounds("open-folder-project-body").is_some(),
            "the dialog did not render"
        );
        let dialog = cx
            .update(|_, cx| workspace.read(cx).open_folder_dialog_for_test())
            .expect("the workspace keeps the dialog");
        dialog.read_with(&cx, |dialog, _| {
            assert_eq!(dialog.selected(), 2);
            assert_eq!(dialog.folder, folder.path());
        });

        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.submit(window, cx)));
        settle(&mut cx);

        let projects = cx.update(|_, cx| with_projects(cx, |projects| projects.to_vec()));
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].folder.as_deref(), Some(folder.path()));
        assert_eq!(
            projects[0].name,
            folder.path().file_name().unwrap().to_string_lossy()
        );
        assert_eq!(projects[0].repos.len(), 2);
        assert!(
            cx.update(|_, cx| workspace.read(cx).project_for_test())
                .is_some(),
            "the project did not open"
        );
        assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 0);
        assert_eq!(
            toasts(&mut cx),
            vec![format!(
                "Opened {} as a project with 2 repositories",
                projects[0].name
            )]
        );
    }

    #[gpui::test]
    fn the_dialog_needs_a_valid_name_and_a_ticked_repository(cx: &mut gpui::TestAppContext) {
        let folder = TempFolder::new("openfolder-name", &["api", "web"]);
        let taken = TempFolder::new("openfolder-taken", &["a"]);
        let taken_repo = taken.path().join("a");
        seed_project_in(cx, "Taken", Some(taken.path().to_path_buf()), &[taken_repo]);
        let (mut cx, workspace) = open_workspace(git(), cx);
        route(&mut cx, &workspace, folder.path());
        let dialog = cx
            .update(|_, cx| workspace.read(cx).open_folder_dialog_for_test())
            .expect("the dialog is open");
        let can =
            |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| dialog.read(cx).can_open(cx));
        assert!(can(&mut cx));

        let name = dialog.read_with(&cx, |dialog, _| dialog.name.clone());
        name.update(&mut cx, |input, cx| input.set_text("taken", cx));
        settle(&mut cx);
        assert!(!can(&mut cx), "a duplicate name");
        name.update(&mut cx, |input, cx| input.set_text("  ", cx));
        settle(&mut cx);
        assert!(!can(&mut cx), "an empty name");
        name.update(&mut cx, |input, cx| input.set_text("platform", cx));
        settle(&mut cx);
        assert!(can(&mut cx));

        dialog.update(&mut cx, |dialog, cx| dialog.set_all_checked(false, cx));
        assert!(!can(&mut cx), "nothing ticked");
        dialog.update(&mut cx, |dialog, cx| dialog.set_checked(1, true, cx));
        assert!(can(&mut cx));
        dialog.read_with(&cx, |dialog, _| assert_eq!(dialog.selected(), 1));
    }

    #[gpui::test]
    fn the_folder_of_an_existing_project_opens_that_project(cx: &mut gpui::TestAppContext) {
        let folder = TempFolder::new("openfolder-existing", &["api", "web"]);
        let repos = [folder.path().join("api"), folder.path().join("web")];
        seed_project_in(cx, "Platform", Some(folder.path().to_path_buf()), &repos);
        let (mut cx, workspace) = open_workspace(git(), cx);

        route(&mut cx, &workspace, folder.path());
        assert!(
            cx.update(|_, cx| workspace.read(cx).project_for_test())
                .is_some(),
            "the existing project did not open"
        );
        assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 0);
        assert_eq!(
            cx.update(|_, cx| with_projects(cx, |projects| projects.len())),
            1,
            "a second project was created"
        );
    }

    #[gpui::test]
    fn a_repository_opens_alone_and_an_empty_folder_says_so(cx: &mut gpui::TestAppContext) {
        let repo = crate::test_support::TempRepo::new("openfolder-repo");
        let empty = TempFolder::new("openfolder-empty", &[]);
        seed_no_projects(cx);
        let (mut cx, workspace) = open_workspace(git(), cx);

        route(&mut cx, &workspace, empty.path());
        assert_eq!(
            toasts(&mut cx),
            vec!["No git repositories in this folder.".to_owned()]
        );
        assert!(cx
            .update(|_, cx| workspace.read(cx).repository_for_test())
            .is_none());

        route(&mut cx, &workspace, repo.path());
        assert!(
            cx.update(|_, cx| workspace.read(cx).repository_for_test())
                .is_some(),
            "the repository did not open"
        );
    }

    #[gpui::test]
    fn the_new_project_action_opens_the_new_project_dialog(cx: &mut gpui::TestAppContext) {
        seed_no_projects(cx);
        let (mut cx, _workspace) = open_workspace(git(), cx);
        cx.update(|window, cx| window.dispatch_action(Box::new(crate::workspace::NewProject), cx));
        settle(&mut cx);
        assert_eq!(cx.update(|window, cx| overlay::layer_count(window, cx)), 1);
        assert!(cx.debug_bounds("new-project-body").is_some());
    }
}
