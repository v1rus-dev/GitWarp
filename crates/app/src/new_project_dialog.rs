//! The New project dialog: a name, a folder that is scanned for repositories
//! (debounced, in the background), a checklist of what was found and the
//! option to add repositories from anywhere else.
//!
//! The pure parts (name rules, the Add validation, creating the record) live
//! in [`crate::projects`]; this module owns the fields and the scan.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    div, px, App, AppContext, ClickEvent, Context, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Subscription, WeakEntity, Window,
};

use git_core::{FoundRepo, ScanOptions};
use ui::metrics::{FONT_MONO, FS_SM, MONO, R_MD};
use ui::theme::{ActiveTheme, ThemeColors};
use ui::{
    dialog, overlay, toast, Banner, BannerKind, Button, Checkbox, Dialog, DialogFocus, DialogHost,
    Icon, IconName, Progress, TextInput, TextInputEvent, ToastKind,
};

use crate::format::{display_path, expand_home, home_dir};
use crate::history_view::unix_now;
use crate::init_flow::PROBE_DEBOUNCE;
use crate::open_dialog::{pick_folder, Browse};
use crate::projects::{
    canonical_root, check_add_repo, create_project, default_project_name, project_for_folder,
    repo_branch, validate_project_name, AddRepoCheck, NameError,
};
use crate::welcome_projects::with_projects;
use crate::workspace::{repo_name, Workspace};

/// The checklist grows a scrollbar past this many rows.
const LIST_ROWS_SHOWN: f32 = 6.;
/// One checklist row's minimum height.
const PICK_ROW_H: f32 = 32.;

/// What the folder scan has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scan {
    /// No folder typed yet.
    Idle,
    Scanning,
    /// `count` repositories below the folder; `truncated` when the scan hit its limit.
    Found {
        count: usize,
        truncated: bool,
    },
    None {
        truncated: bool,
    },
    /// The folder does not exist.
    Missing,
    /// The folder is itself a repository.
    SelfRepo {
        root: PathBuf,
        branch: Option<String>,
    },
}

/// One checklist row.
struct Candidate {
    path: PathBuf,
    name: SharedString,
    /// The path shown under the name: relative to the scanned folder, or the
    /// `~`-shortened location for a repository added by hand.
    rel: SharedString,
    branch: Option<SharedString>,
    checked: bool,
    /// Added with "Add repository from another location…": survives a rescan.
    extra: bool,
    focus: FocusHandle,
}

/// What the background scan of a folder returned.
struct ScanOutput {
    root: PathBuf,
    kind: ScanKind,
}

enum ScanKind {
    Missing,
    SelfRepo {
        branch: Option<String>,
    },
    Repos {
        repos: Vec<FoundRepo>,
        truncated: bool,
    },
}

fn scan_folder(folder: &Path) -> ScanOutput {
    if !folder.is_dir() {
        return ScanOutput {
            root: folder.to_path_buf(),
            kind: ScanKind::Missing,
        };
    }
    let root = canonical_root(folder);
    let result = git_core::find_repositories(&root, &ScanOptions::default());
    let kind = if result.root_is_repo {
        ScanKind::SelfRepo {
            branch: repo_branch(&root),
        }
    } else {
        ScanKind::Repos {
            repos: result.repos,
            truncated: result.truncated,
        }
    };
    ScanOutput { root, kind }
}

pub(crate) struct NewProjectDialog {
    layer: Option<overlay::LayerId>,
    host: Option<Entity<DialogHost>>,
    workspace: WeakEntity<Workspace>,
    home: Option<PathBuf>,
    name: Entity<TextInput>,
    folder: Entity<TextInput>,
    /// Set while the dialog fills the folder field itself: the change event
    /// that follows must not restart the scan with the debounce.
    ignore_folder_change: bool,
    /// The user typed their own name; until then it follows the folder name.
    name_edited: bool,
    /// The name the dialog filled in itself, to tell its change event from the user's.
    auto_name: String,
    scan: Scan,
    /// Bumped by every folder change: an older scan's answer is dropped.
    generation: u64,
    candidates: Vec<Candidate>,
    /// The canonical folder the checklist was scanned from; kept as the
    /// project's folder.
    scan_root: Option<PathBuf>,
    /// Why the last "add from another location" was refused.
    add_error: Option<SharedString>,
    name_focus: FocusHandle,
    folder_focus: FocusHandle,
    browse_focus: FocusHandle,
    open_repo_focus: FocusHandle,
    just_this_focus: FocusHandle,
    add_focus: FocusHandle,
    cancel_focus: FocusHandle,
    primary_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl NewProjectDialog {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder(ui::t!("projects.name.placeholder"), cx);
            input
        });
        let folder = cx.new(|cx| {
            let mut input = TextInput::new(window, cx);
            input.set_placeholder("~/work/my-product", cx);
            input.set_font_family(FONT_MONO, cx);
            input
        });
        let name_focus = name.read(cx).focus_handle().clone();
        let folder_focus = folder.read(cx).focus_handle().clone();
        let subscriptions = vec![
            cx.subscribe(&name, |this, _, event: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(text) = event {
                    if *text != this.auto_name {
                        this.name_edited = true;
                    }
                    this.refresh(cx);
                }
            }),
            cx.subscribe(&folder, |this, _, event: &TextInputEvent, cx| {
                if matches!(event, TextInputEvent::Changed(_)) {
                    this.on_folder_changed(cx);
                }
            }),
        ];
        Self {
            layer: None,
            host: None,
            workspace,
            home: home_dir(),
            name,
            folder,
            ignore_folder_change: false,
            name_edited: false,
            auto_name: String::new(),
            scan: Scan::Idle,
            generation: 0,
            candidates: Vec::new(),
            scan_root: None,
            add_error: None,
            name_focus,
            folder_focus,
            browse_focus: cx.focus_handle().tab_stop(true),
            open_repo_focus: cx.focus_handle().tab_stop(true),
            just_this_focus: cx.focus_handle().tab_stop(true),
            add_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            primary_focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    /// Whether the dialog's layer was closed (Esc, the scrim, Cancel).
    pub(crate) fn layer_gone(&self, window: &Window, cx: &App) -> bool {
        match self.layer {
            Some(layer) => overlay::layer_view(layer, window, cx).is_none(),
            None => true,
        }
    }

    fn notify_host(&self, cx: &mut App) {
        if let Some(host) = &self.host {
            host.update(cx, |_, cx| cx.notify());
        }
    }

    /// Repaints the dialog after any state change and keeps the name field's
    /// error border in step with the name rules.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let error = self.name_error(cx).is_some();
        self.name.update(cx, |input, cx| input.set_error(error, cx));
        self.notify_host(cx);
        cx.notify();
    }

    fn folder_text(&self, cx: &App) -> String {
        self.folder.read(cx).text().trim().to_owned()
    }

    fn name_text(&self, cx: &App) -> String {
        self.name.read(cx).text().to_owned()
    }

    fn name_result(&self, cx: &App) -> Result<String, NameError> {
        let name = self.name_text(cx);
        with_projects(cx, |projects| validate_project_name(projects, &name, None))
    }

    /// The error under the name field: an empty name only once the user has
    /// touched the field, a duplicate at once.
    fn name_error(&self, cx: &App) -> Option<NameError> {
        match self.name_result(cx) {
            Err(NameError::Empty) if !self.name_edited => None,
            Err(error) => Some(error),
            Ok(_) => None,
        }
    }

    fn checked_paths(&self) -> Vec<PathBuf> {
        self.candidates
            .iter()
            .filter(|candidate| candidate.checked)
            .map(|candidate| candidate.path.clone())
            .collect()
    }

    /// The number of ticked repositories; nothing counts while a scan runs or
    /// the folder is a single repository that was not chosen yet.
    fn selected(&self) -> usize {
        match self.scan {
            Scan::Scanning | Scan::SelfRepo { .. } => 0,
            _ => self.candidates.iter().filter(|c| c.checked).count(),
        }
    }

    fn can_create(&self, cx: &App) -> bool {
        self.name_result(cx).is_ok() && self.selected() > 0
    }

    /// Follows the folder text with the name, until the user names it.
    fn sync_default_name(&mut self, cx: &mut Context<Self>) {
        if self.name_edited {
            return;
        }
        let text = self.folder_text(cx);
        let next = if text.is_empty() {
            String::new()
        } else {
            default_project_name(&expand_home(&text, self.home.as_deref()))
        };
        if self.name_text(cx) != next {
            self.auto_name = next.clone();
            self.name.update(cx, |input, cx| input.set_text(next, cx));
        }
    }

    fn on_folder_changed(&mut self, cx: &mut Context<Self>) {
        if self.ignore_folder_change {
            self.ignore_folder_change = false;
            return;
        }
        self.sync_default_name(cx);
        let text = self.folder_text(cx);
        if text.is_empty() {
            self.generation += 1;
            self.scan = Scan::Idle;
            self.scan_root = None;
            self.drop_scanned();
            self.refresh(cx);
        } else {
            let path = expand_home(&text, self.home.as_deref());
            self.start_scan(path, true, cx);
        }
    }

    /// Fills the folder field from the dialog itself (Browse) and scans at once.
    pub(crate) fn choose_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let label = display_path(&path, self.home.as_deref());
        if self.folder.read(cx).text() != label {
            self.ignore_folder_change = true;
            self.folder
                .update(cx, |input, cx| input.set_text(label, cx));
        }
        self.sync_default_name(cx);
        self.start_scan(path, false, cx);
    }

    /// Forgets the repositories of the last scan; the ones added by hand stay.
    fn drop_scanned(&mut self) {
        self.candidates.retain(|candidate| candidate.extra);
    }

    fn start_scan(&mut self, folder: PathBuf, debounced: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.scan = Scan::Scanning;
        self.scan_root = None;
        self.drop_scanned();
        self.refresh(cx);
        cx.spawn(async move |this, cx| {
            if debounced {
                cx.background_executor().timer(PROBE_DEBOUNCE).await;
            }
            // A keystroke after this scan was scheduled made it obsolete.
            let current = this.update(cx, |dialog, _| dialog.generation).ok();
            if current != Some(generation) {
                return;
            }
            let output = cx
                .background_executor()
                .spawn(async move { scan_folder(&folder) })
                .await;
            this.update(cx, |dialog, cx| dialog.finish_scan(generation, output, cx))
                .ok();
        })
        .detach();
    }

    fn finish_scan(&mut self, generation: u64, output: ScanOutput, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        let ScanOutput { root, kind } = output;
        match kind {
            ScanKind::Missing => self.scan = Scan::Missing,
            ScanKind::SelfRepo { branch } => self.scan = Scan::SelfRepo { root, branch },
            ScanKind::Repos { repos, truncated } => {
                let count = repos.len();
                let mut scanned = Vec::with_capacity(count);
                for repo in repos {
                    let rel = repo
                        .path
                        .strip_prefix(&root)
                        .unwrap_or(&repo.path)
                        .display()
                        .to_string();
                    scanned.push(self.candidate(repo.path, rel, repo.branch, false, cx));
                }
                // A repository that was added by hand and is now also found
                // is listed once.
                self.candidates
                    .retain(|extra| !scanned.iter().any(|found| found.path == extra.path));
                scanned.append(&mut self.candidates);
                self.candidates = scanned;
                self.scan_root = Some(root);
                self.scan = if count > 0 {
                    Scan::Found { count, truncated }
                } else {
                    Scan::None { truncated }
                };
            }
        }
        self.refresh(cx);
    }

    fn candidate(
        &self,
        path: PathBuf,
        rel: String,
        branch: Option<String>,
        extra: bool,
        cx: &mut Context<Self>,
    ) -> Candidate {
        Candidate {
            name: repo_name(&path),
            path,
            rel: rel.into(),
            branch: branch.map(Into::into),
            checked: true,
            extra,
            focus: cx.focus_handle().tab_stop(true),
        }
    }

    fn set_checked(&mut self, index: usize, checked: bool, cx: &mut Context<Self>) {
        if let Some(candidate) = self.candidates.get_mut(index) {
            candidate.checked = checked;
        }
        self.refresh(cx);
    }

    fn set_all_checked(&mut self, checked: bool, cx: &mut Context<Self>) {
        for candidate in &mut self.candidates {
            candidate.checked = checked;
        }
        self.refresh(cx);
    }

    fn browse_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = picked.await;
            this.update_in(cx, |dialog, window, cx| match outcome {
                Browse::Picked(Some(path)) => dialog.choose_folder(path, cx),
                Browse::Picked(None) | Browse::Cancelled => {}
                Browse::Failed(message) => picker_failed(message, window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn browse_location(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(cx);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = picked.await;
            this.update_in(cx, |dialog, window, cx| match outcome {
                Browse::Picked(Some(path)) => dialog.add_location(path, cx),
                Browse::Picked(None) | Browse::Cancelled => {}
                Browse::Failed(message) => picker_failed(message, window, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Validates `picked` as one more repository of the project and, when it
    /// is one, adds it to the checklist ticked.
    pub(crate) fn add_location(&mut self, picked: PathBuf, cx: &mut Context<Self>) {
        let existing: Vec<PathBuf> = self.candidates.iter().map(|c| c.path.clone()).collect();
        cx.spawn(async move |this, cx| {
            let (path, check) = cx
                .background_executor()
                .spawn(async move {
                    let path = canonical_root(&picked);
                    let check = check_add_repo(&existing, &path);
                    (path, check)
                })
                .await;
            this.update(cx, |dialog, cx| dialog.finish_add(path, check, cx))
                .ok();
        })
        .detach();
    }

    fn finish_add(&mut self, path: PathBuf, check: AddRepoCheck, cx: &mut Context<Self>) {
        // A scan that finished meanwhile may have listed it already.
        let check = match check {
            AddRepoCheck::Ok { name, .. } if self.candidates.iter().any(|c| c.path == path) => {
                AddRepoCheck::Duplicate { name }
            }
            other => other,
        };
        match check {
            AddRepoCheck::Ok { branch, .. } => {
                let rel = display_path(&path, self.home.as_deref());
                let candidate = self.candidate(path, rel, branch, true, cx);
                self.candidates.push(candidate);
                self.add_error = None;
            }
            other => self.add_error = Some(add_error_text(&other)),
        }
        self.refresh(cx);
    }

    /// "Create project with just this": the single repository becomes the checklist.
    fn just_this(&mut self, cx: &mut Context<Self>) {
        let Scan::SelfRepo { root, branch } = self.scan.clone() else {
            return;
        };
        let rel = display_path(&root, self.home.as_deref());
        let candidate = self.candidate(root, rel, branch, false, cx);
        self.candidates.retain(|c| c.path != candidate.path);
        self.candidates.insert(0, candidate);
        // A project of one repository has no folder to rescan.
        self.scan_root = None;
        self.scan = Scan::Found {
            count: 1,
            truncated: false,
        };
        self.refresh(cx);
    }

    /// "Open as repository": opens the folder as a single repository and closes the dialog.
    fn open_as_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Scan::SelfRepo { root, .. } = self.scan.clone() else {
            return;
        };
        let name = repo_name(&root);
        self.close(window, cx);
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| {
                workspace.open_repository(root, window, cx);
            });
        }
        toast::show(
            ToastKind::Ok,
            ui::t!("projects.new.toast_opened_repo", name = name),
            window,
            cx,
        );
    }

    /// Create project: stores the record and opens it. A folder that already
    /// is a project's folder opens that project instead of making a second one.
    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(name) = self.name_result(cx) else {
            return;
        };
        if self.selected() == 0 {
            return;
        }
        let repos = self.checked_paths();
        let folder = self.scan_root.clone();
        let existing = folder.as_deref().and_then(|folder| {
            with_projects(cx, |projects| {
                project_for_folder(projects, folder).map(|project| project.id.clone())
            })
        });
        let (id, created) = match existing {
            Some(id) => (id, false),
            None => {
                let mut stored = None;
                let now = unix_now();
                crate::update_settings(cx, |settings| {
                    stored =
                        create_project(&mut settings.projects, &name, folder, &repos, now).ok();
                });
                match stored {
                    Some(id) => (id, true),
                    None => return,
                }
            }
        };
        self.close(window, cx);
        self.open_created(&id, window, cx);
        if created {
            toast::show(
                ToastKind::Ok,
                ui::i18n::t_count(
                    "projects.new.toast_created",
                    repos.len() as u64,
                    &[("name", &name)],
                ),
                window,
                cx,
            );
        }
    }

    fn open_created(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            workspace.update(cx, |workspace, cx| workspace.open_project(id, window, cx));
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(layer) = self.layer.take() {
            dialog::close(layer, window, cx);
        }
    }
}

/// No xdg portal, no picker: the same toast as the Open dialog.
pub(crate) fn picker_failed(message: String, window: &mut Window, cx: &mut App) {
    toast::show(
        ToastKind::Error,
        ui::t!("welcome.open.picker_failed", message = message),
        window,
        cx,
    );
}

/// The inline error of a refused "add from another location".
pub(crate) fn add_error_text(check: &AddRepoCheck) -> SharedString {
    match check {
        AddRepoCheck::Ok { .. } => SharedString::default(),
        AddRepoCheck::NotARepository => ui::t!("projects.add.error_not_repo"),
        AddRepoCheck::Duplicate { name } => ui::t!("projects.add.error_duplicate", name = name),
        AddRepoCheck::LinkedWorktree { main: Some(main) } => {
            ui::t!("projects.add.error_linked", main = main)
        }
        AddRepoCheck::LinkedWorktree { main: None } => ui::t!("projects.add.error_linked_unknown"),
        AddRepoCheck::Missing => ui::t!("projects.add.error_missing"),
    }
}

/// Opens the dialog; the welcome screen keeps the returned state.
pub(crate) fn open(
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<NewProjectDialog> {
    let dialog = cx.new(|cx| NewProjectDialog::new(workspace, window, cx));
    let state = dialog.downgrade();
    let (layer, host) = dialog::open_with_view(window, cx, move |_, cx| match state.upgrade() {
        Some(state) => build(&state, cx),
        None => Dialog::new(ui::t!("projects.new.title")).icon(IconName::Box),
    });
    dialog.update(cx, |dialog, _| {
        dialog.layer = Some(layer);
        dialog.host = Some(host);
    });
    dialog
}

/// A labelled field: label (with the required star), the control, then the
/// error line, or the help text while there is no error.
pub(crate) fn field_shell(
    label: SharedString,
    required: bool,
    control: impl IntoElement,
    error: Option<SharedString>,
    help: Option<SharedString>,
    colors: ThemeColors,
) -> gpui::Div {
    let mut field = div().flex().flex_col().gap(px(4.)).child(
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .text_size(FS_SM)
            .text_color(colors.muted)
            .child(label)
            .when(required, |label| {
                label.child(div().text_size(FS_SM).text_color(colors.error).child("*"))
            }),
    );
    field = field.child(control);
    if let Some(error) = error {
        field.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(FS_SM)
                .text_color(colors.error)
                .child(Icon::new(IconName::Err).size(px(12.)).color(colors.error))
                .child(error),
        )
    } else if let Some(help) = help {
        field.child(div().text_size(FS_SM).text_color(colors.muted).child(help))
    } else {
        field
    }
}

/// The text of a name error, as shown under the field.
pub(crate) fn name_error_text(error: NameError) -> SharedString {
    match error {
        NameError::Empty => ui::t!("projects.name.error_empty"),
        NameError::Duplicate => ui::t!("projects.name.error_duplicate"),
    }
}

type ClickAction = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn build(state: &Entity<NewProjectDialog>, cx: &App) -> Dialog {
    let colors = cx.theme().colors;
    let dialog = state.read(cx);
    let selected = dialog.selected();
    let enabled = dialog.can_create(cx);
    let folder_label = dialog.folder_text(cx);

    let act = |f: fn(&mut NewProjectDialog, &mut Window, &mut Context<NewProjectDialog>)| {
        let state = state.clone();
        Box::new(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| f(dialog, window, cx));
        }) as ClickAction
    };

    let name_field = field_shell(
        ui::t!("projects.name.label"),
        true,
        dialog.name.clone(),
        dialog.name_error(cx).map(name_error_text),
        Some(ui::t!("projects.name.help")),
        colors,
    );

    let folder_field = field_shell(
        ui::t!("projects.new.folder"),
        false,
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(dialog.folder.clone()))
            .child(
                Button::new("proj-browse")
                    .label(ui::t!("projects.new.browse"))
                    .focus_handle(dialog.browse_focus.clone())
                    .on_click(act(|dialog, window, cx| dialog.browse_folder(window, cx))),
            ),
        None,
        Some(ui::t!("projects.new.folder_help")),
        colors,
    );

    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .debug_selector(|| "new-project-body".to_owned())
        .child(name_field)
        .child(folder_field);

    let mut focus_order = vec![
        DialogFocus::input(dialog.name_focus.clone()),
        DialogFocus::input(dialog.folder_focus.clone()),
        DialogFocus::control(dialog.browse_focus.clone()),
    ];
    let checklist_focus = |focus_order: &mut Vec<DialogFocus>| {
        for candidate in &dialog.candidates {
            focus_order.push(DialogFocus::control(candidate.focus.clone()));
        }
    };

    match &dialog.scan {
        Scan::Idle => {
            if !dialog.candidates.is_empty() {
                body = body.child(candidates_checklist(state, &dialog.candidates, colors));
                checklist_focus(&mut focus_order);
            }
        }
        Scan::Scanning => {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        Progress::new("proj-scan-progress", 0.)
                            .dialog()
                            .fill()
                            .indeterminate(),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(FS_SM)
                            .text_color(colors.muted)
                            .child(ui::Spinner::new("proj-scan-spinner", px(12.)))
                            .child(div().min_w_0().truncate().child(ui::t!(
                                "projects.new.scanning",
                                folder = folder_label.clone()
                            ))),
                    ),
            );
        }
        Scan::Found { count, truncated } => {
            if *truncated {
                body = body.child(truncated_banner());
            }
            body = body
                .child(pick_head(
                    ui::i18n::t_count(
                        "projects.new.found",
                        *count as u64,
                        &[("folder", &folder_label)],
                    ),
                    {
                        let state = state.clone();
                        Rc::new(move |checked, cx: &mut App| {
                            state.update(cx, |dialog, cx| dialog.set_all_checked(checked, cx));
                        })
                    },
                    colors,
                ))
                .child(candidates_checklist(state, &dialog.candidates, colors));
            checklist_focus(&mut focus_order);
        }
        Scan::None { truncated } => {
            body = body.child(
                Banner::new(BannerKind::Info, ui::t!("projects.new.none_title"))
                    .body(ui::t!("projects.new.none_body")),
            );
            if *truncated {
                body = body.child(truncated_banner());
            }
            if !dialog.candidates.is_empty() {
                body = body.child(candidates_checklist(state, &dialog.candidates, colors));
                checklist_focus(&mut focus_order);
            }
        }
        Scan::Missing => {
            body = body.child(Banner::new(
                BannerKind::Error,
                ui::t!("projects.add.error_missing"),
            ));
        }
        Scan::SelfRepo { .. } => {
            body = body
                .child(
                    Banner::new(BannerKind::Info, ui::t!("projects.new.single_title"))
                        .body(ui::t!("projects.new.single_body")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("proj-open-repo")
                                .label(ui::t!("projects.new.open_as_repo"))
                                .focus_handle(dialog.open_repo_focus.clone())
                                .on_click(act(|dialog, window, cx| {
                                    dialog.open_as_repository(window, cx)
                                })),
                        )
                        .child(
                            Button::new("proj-just-this")
                                .label(ui::t!("projects.new.just_this"))
                                .focus_handle(dialog.just_this_focus.clone())
                                .on_click(act(|dialog, _, cx| dialog.just_this(cx))),
                        ),
                );
            focus_order.push(DialogFocus::control(dialog.open_repo_focus.clone()));
            focus_order.push(DialogFocus::control(dialog.just_this_focus.clone()));
        }
    }

    if let Some(error) = &dialog.add_error {
        body = body.child(Banner::new(BannerKind::Error, error.clone()));
    }
    let can_add = matches!(
        dialog.scan,
        Scan::Idle | Scan::Found { .. } | Scan::None { .. }
    );
    if can_add {
        let label = if dialog.candidates.iter().any(|c| c.extra) {
            ui::t!("projects.new.add_another")
        } else {
            ui::t!("projects.new.add_other")
        };
        body = body.child(
            div().flex().child(
                Button::new("proj-add-other")
                    .label(label)
                    .icon(IconName::Plus)
                    .focus_handle(dialog.add_focus.clone())
                    .on_click(act(|dialog, window, cx| dialog.browse_location(window, cx))),
            ),
        );
        focus_order.push(DialogFocus::control(dialog.add_focus.clone()));
    }

    let footer = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            Button::new("proj-cancel")
                .label(ui::t!("dialogs.common.cancel"))
                .min_width(px(72.))
                .focus_handle(dialog.cancel_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.close(window, cx))),
        )
        .child(
            Button::primary("proj-create")
                .label(ui::t!("projects.new.create"))
                .min_width(px(72.))
                .disabled(!enabled)
                .focus_handle(dialog.primary_focus.clone())
                .on_click(act(|dialog, window, cx| dialog.create(window, cx))),
        );
    focus_order.push(DialogFocus::control(dialog.cancel_focus.clone()));
    focus_order.push(DialogFocus::control(dialog.primary_focus.clone()));

    let on_default = {
        let state = state.clone();
        move |window: &mut Window, cx: &mut App| {
            state.update(cx, |dialog, cx| dialog.create(window, cx));
        }
    };
    let mut panel = Dialog::new(ui::t!("projects.new.title"))
        .icon(IconName::Box)
        .width(px(560.))
        .compact_body()
        .body(body)
        .footer(footer)
        .focus_order(focus_order)
        .autofocus(dialog.name_focus.clone())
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

fn truncated_banner() -> Banner {
    Banner::new(BannerKind::Warn, ui::t!("projects.new.truncated"))
}

/// Called with whether Select all (true) or Select none (false) was clicked.
pub(crate) type SelectAllFn = Rc<dyn Fn(bool, &mut App)>;

/// The head above a checklist: `label` with Select all / Select none.
pub(crate) fn pick_head(
    label: SharedString,
    on_select: SelectAllFn,
    colors: ThemeColors,
) -> impl IntoElement {
    let link = |id: &'static str, text: SharedString, checked: bool| {
        let on_select = on_select.clone();
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .cursor_pointer()
            .text_color(colors.accent)
            .hover(|style| style.underline())
            .on_click(move |_, _, cx| on_select(checked, cx))
            .child(text)
    };
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .text_size(FS_SM)
        .text_color(colors.muted)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(colors.text)
                .child(label),
        )
        .child(link(
            "proj-select-all",
            ui::t!("projects.new.select_all"),
            true,
        ))
        .child(link(
            "proj-select-none",
            ui::t!("projects.new.select_none"),
            false,
        ))
}

/// One row of [`checklist`].
pub(crate) struct ChecklistRow {
    pub name: SharedString,
    /// The path shown under the name.
    pub rel: SharedString,
    pub branch: Option<SharedString>,
    pub checked: bool,
    pub focus: FocusHandle,
}

/// Called with the row's index and whether it is ticked now.
pub(crate) type ToggleFn = Rc<dyn Fn(usize, bool, &mut Window, &mut App)>;

/// The checklist of the New project dialog's candidates.
fn candidates_checklist(
    state: &Entity<NewProjectDialog>,
    candidates: &[Candidate],
    colors: ThemeColors,
) -> impl IntoElement {
    let rows = candidates
        .iter()
        .map(|candidate| ChecklistRow {
            name: candidate.name.clone(),
            rel: candidate.rel.clone(),
            branch: candidate.branch.clone(),
            checked: candidate.checked,
            focus: candidate.focus.clone(),
        })
        .collect();
    let state = state.clone();
    let toggle: ToggleFn = Rc::new(move |index, checked, _, cx| {
        state.update(cx, |dialog, cx| dialog.set_checked(index, checked, cx));
    });
    checklist(rows, toggle, colors)
}

/// The bordered list of repositories: checkbox and bold name, the branch on
/// the right (mono, muted), the relative path below.
pub(crate) fn checklist(
    candidates: Vec<ChecklistRow>,
    on_toggle: ToggleFn,
    colors: ThemeColors,
) -> impl IntoElement {
    let count = candidates.len();
    let mut list = div()
        .id("proj-checklist")
        .debug_selector(|| "proj-checklist".to_owned())
        .w_full()
        .flex()
        .flex_col()
        .border_1()
        .border_color(colors.border)
        .rounded(R_MD)
        .bg(colors.bg)
        .max_h(px(PICK_ROW_H * LIST_ROWS_SHOWN + 6.))
        .overflow_y_scroll();
    for (index, candidate) in candidates.iter().enumerate() {
        let toggle = {
            let on_toggle = on_toggle.clone();
            move |checked: bool, window: &mut Window, cx: &mut App| {
                on_toggle(index, checked, window, cx)
            }
        };
        let mut row = div()
            .id(ElementId::named_usize("proj-candidate", index))
            .debug_selector(move || format!("proj-candidate-{index}"))
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(2.))
            .min_h(px(PICK_ROW_H))
            .px(px(10.))
            .py(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div().flex_1().min_w_0().child(
                            Checkbox::new(("proj-check", index))
                                .label_element(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(candidate.name.clone()),
                                )
                                .checked(candidate.checked)
                                .focus_handle(candidate.focus.clone())
                                .on_toggle(toggle),
                        ),
                    )
                    .when_some(candidate.branch.clone(), |line, branch| {
                        line.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .font_family(FONT_MONO)
                                .text_size(FS_SM)
                                .text_color(colors.muted)
                                .child(
                                    Icon::new(IconName::Branch)
                                        .size(px(12.))
                                        .color(colors.muted),
                                )
                                .child(branch),
                        )
                    }),
            )
            .child(
                div()
                    .pl(px(26.))
                    .truncate()
                    .font_family(FONT_MONO)
                    .text_size(MONO)
                    .text_color(colors.muted)
                    .child(candidate.rel.clone()),
            );
        if index + 1 < count {
            row = row.border_b_1().border_color(colors.border);
        }
        list = list.child(row);
    }
    list
}

/// The state shared with tests: the repositories the dialog lists.
#[cfg(test)]
impl NewProjectDialog {
    fn listed(&self) -> Vec<PathBuf> {
        self.candidates.iter().map(|c| c.path.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::{ProjectRecord, ProjectRepo};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A folder holding two fake repositories (`.git/HEAD` is all the scan reads).
    struct Tree(PathBuf);

    impl Tree {
        fn new() -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let root =
                std::env::temp_dir().join(format!("gitwarp-newproject-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for name in ["api", "web"] {
                std::fs::create_dir_all(root.join(name).join(".git")).unwrap();
                std::fs::write(root.join(name).join(".git/HEAD"), "ref: refs/heads/main\n")
                    .unwrap();
            }
            Self(canonical_root(&root))
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn seeded(name: &str) -> ProjectRecord {
        ProjectRecord {
            id: "p1".to_owned(),
            name: name.to_owned(),
            folder: None,
            repos: vec![ProjectRepo {
                path: PathBuf::from("/r/a"),
            }],
            last_repo: None,
            last_opened: 1,
            hidden_tabs: Vec::new(),
            dismissed_found: Vec::new(),
        }
    }

    fn open_dialog(
        cx: &mut gpui::TestAppContext,
        projects: Vec<ProjectRecord>,
    ) -> (gpui::VisualTestContext, Entity<NewProjectDialog>) {
        cx.update(|cx| {
            cx.set_global(crate::AppSettings {
                path: None,
                settings: crate::settings::Settings {
                    projects,
                    ..Default::default()
                },
                save_in_flight: false,
                dirty: false,
            });
        });
        let (mut cx, workspace) =
            crate::test_support::open_workspace(crate::test_support::git(), cx);
        let dialog = cx.update(|window, cx| open(workspace.downgrade(), window, cx));
        cx.run_until_parked();
        (cx, dialog)
    }

    fn type_name(cx: &mut gpui::VisualTestContext, dialog: &Entity<NewProjectDialog>, text: &str) {
        let name = dialog.read_with(cx, |dialog, _| dialog.name.clone());
        name.update(cx, |input, cx| input.set_text(text, cx));
        cx.run_until_parked();
    }

    fn can_create(cx: &mut gpui::VisualTestContext, dialog: &Entity<NewProjectDialog>) -> bool {
        cx.update(|_, cx| dialog.read(cx).can_create(cx))
    }

    #[gpui::test]
    fn a_duplicate_name_disables_create_and_a_scan_enables_it(cx: &mut gpui::TestAppContext) {
        let tree = Tree::new();
        let (mut cx, dialog) = open_dialog(cx, vec![seeded("Home-Lab")]);
        assert!(!can_create(&mut cx, &dialog), "nothing is selected yet");

        // Scanning a parent of two repositories lists both and ticks them.
        let root = tree.0.clone();
        dialog.update(&mut cx, |dialog, cx| dialog.choose_folder(root.clone(), cx));
        cx.run_until_parked();
        dialog.read_with(&cx, |dialog, _| {
            assert_eq!(dialog.listed(), vec![root.join("api"), root.join("web")]);
            assert_eq!(dialog.selected(), 2);
            assert!(matches!(dialog.scan, Scan::Found { count: 2, .. }));
        });
        assert!(
            can_create(&mut cx, &dialog),
            "the folder name is free and two repositories are ticked"
        );

        // The name follows the folder until it is edited; a taken name is refused.
        type_name(&mut cx, &dialog, "home-lab");
        assert!(!can_create(&mut cx, &dialog), "a duplicate name");
        let error = cx.update(|_, cx| dialog.read(cx).name_error(cx));
        assert_eq!(error, Some(NameError::Duplicate));
        type_name(&mut cx, &dialog, "work");
        assert!(can_create(&mut cx, &dialog));

        // Unticking everything disables it again.
        dialog.update(&mut cx, |dialog, cx| dialog.set_all_checked(false, cx));
        assert!(!can_create(&mut cx, &dialog), "no repository ticked");
    }

    #[gpui::test]
    fn create_stores_the_project_and_closes_the_dialog(cx: &mut gpui::TestAppContext) {
        let tree = Tree::new();
        let (mut cx, dialog) = open_dialog(cx, Vec::new());
        let root = tree.0.clone();
        dialog.update(&mut cx, |dialog, cx| dialog.choose_folder(root.clone(), cx));
        cx.run_until_parked();
        // Only the second repository is ticked.
        dialog.update(&mut cx, |dialog, cx| dialog.set_checked(0, false, cx));
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.create(window, cx)));
        cx.run_until_parked();

        let projects = cx.update(|_, cx| with_projects(cx, |projects| projects.to_vec()));
        assert_eq!(projects.len(), 1);
        assert_eq!(
            projects[0].name,
            root.file_name().unwrap().to_string_lossy()
        );
        assert_eq!(projects[0].folder, Some(root.clone()));
        assert_eq!(
            projects[0]
                .repos
                .iter()
                .map(|r| r.path.clone())
                .collect::<Vec<_>>(),
            vec![root.join("web")]
        );
        assert_eq!(
            cx.update(|window, cx| overlay::layer_count(window, cx)),
            0,
            "the dialog stayed open"
        );
    }

    #[gpui::test]
    fn adding_a_location_validates_it(cx: &mut gpui::TestAppContext) {
        let tree = Tree::new();
        let (mut cx, dialog) = open_dialog(cx, Vec::new());
        let plain = tree.0.join("notes");
        std::fs::create_dir_all(&plain).unwrap();

        dialog.update(&mut cx, |dialog, cx| dialog.add_location(plain, cx));
        cx.run_until_parked();
        dialog.read_with(&cx, |dialog, _| {
            assert_eq!(
                dialog.add_error.as_deref(),
                Some("This folder is not a git repository.")
            );
            assert!(dialog.candidates.is_empty());
        });

        let api = tree.0.join("api");
        dialog.update(&mut cx, |dialog, cx| dialog.add_location(api.clone(), cx));
        cx.run_until_parked();
        dialog.read_with(&cx, |dialog, _| {
            assert_eq!(dialog.add_error, None);
            assert_eq!(dialog.listed(), vec![api.clone()]);
        });
        // Idle with one hand-picked repository: only the name is missing.
        assert!(!can_create(&mut cx, &dialog));
        type_name(&mut cx, &dialog, "tools");
        assert!(can_create(&mut cx, &dialog));

        // The same folder again is a duplicate.
        dialog.update(&mut cx, |dialog, cx| dialog.add_location(api, cx));
        cx.run_until_parked();
        dialog.read_with(&cx, |dialog, _| {
            assert_eq!(
                dialog.add_error.as_deref(),
                Some("api is already in this project.")
            );
            assert_eq!(dialog.candidates.len(), 1);
        });
    }

    #[gpui::test]
    fn a_single_repository_offers_just_this(cx: &mut gpui::TestAppContext) {
        let tree = Tree::new();
        let (mut cx, dialog) = open_dialog(cx, Vec::new());
        let api = tree.0.join("api");
        dialog.update(&mut cx, |dialog, cx| dialog.choose_folder(api.clone(), cx));
        cx.run_until_parked();
        dialog.read_with(&cx, |dialog, _| {
            assert!(matches!(dialog.scan, Scan::SelfRepo { .. }));
            assert_eq!(dialog.selected(), 0);
        });
        assert!(!can_create(&mut cx, &dialog));
        dialog.update(&mut cx, |dialog, cx| dialog.just_this(cx));
        assert!(can_create(&mut cx, &dialog));
        dialog.read_with(&cx, |dialog, _| {
            assert_eq!(dialog.listed(), vec![api]);
            assert_eq!(dialog.scan_root, None);
        });
    }
}
