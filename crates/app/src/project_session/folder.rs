//! The project folder: adding repositories, rescanning it for new ones and
//! locating a moved one.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::{Context, Window};

use git_core::Repo;
use ui::{toast, ToastKind};

use crate::add_repo_dialog::{self, AddFn};
use crate::folder_picker::{
    locate_outcome, locate_root, pick_folder, picker_failed, Browse, LocateOutcome,
};
use crate::format::{display_path, home_dir};
use crate::project_panel::FoundBanner;
use crate::projects::{self, Relocated};
use crate::rescan::{self, AddManyFn, Scanned};
use crate::workspace::repo_name;

use super::{rescan_toast_text, ProjectSession};

impl ProjectSession {
    /// The banner's data while a rescan's finds wait.
    pub(super) fn found_banner(&self) -> Option<FoundBanner> {
        let folder = self.record.folder.as_deref()?;
        (!self.found.is_empty()).then(|| FoundBanner {
            count: self.found.len(),
            folder: display_path(folder, home_dir().as_deref()).into(),
        })
    }

    /// Add repository…: the dialog; the repository is added when it is confirmed.
    pub(super) fn open_add_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .add_dialog
            .as_ref()
            .is_some_and(|dialog| !dialog.read(cx).layer_gone(window, cx))
        {
            return;
        }
        let weak = cx.weak_entity();
        let on_add: AddFn = Rc::new(move |path, window, cx| {
            weak.update(cx, |session, cx| session.add_repos(vec![path], window, cx))
                .ok();
        });
        self.add_dialog = Some(add_repo_dialog::open(
            self.record.id.clone(),
            self.record.name.clone().into(),
            on_add,
            window,
            cx,
        ));
    }

    /// Adds repositories to the project (in the order given, after the
    /// existing ones). Nothing is switched: the new rows get their status read.
    pub(super) fn add_repos(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.record.id.clone();
        let mut added = 0;
        let list = paths.clone();
        crate::update_settings(cx, |settings| {
            added = projects::add_repos(&mut settings.projects, &id, &list);
        });
        self.found.retain(|found| !paths.contains(&found.path));
        self.push_chrome(cx);
        cx.notify();
        let project = self.record.name.clone();
        let text = match (paths.as_slice(), added) {
            (_, 0) => return,
            ([only], _) => ui::t!(
                "projects.add.toast",
                name = repo_name(only),
                project = project
            ),
            _ => ui::i18n::t_count(
                "projects.found.added",
                added as u64,
                &[("project", &project)],
            ),
        };
        toast::show(ToastKind::Ok, text, window, cx);
    }

    /// Rescan folder: looks below the project's folder (off the UI thread) for
    /// repositories that are not in the project and not dismissed. `manual`
    /// says so with toasts; the silent run on open only shows the banner.
    pub(super) fn rescan(&mut self, manual: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.record.folder.clone() else {
            return;
        };
        if manual {
            toast::show(
                ToastKind::Info,
                ui::t!(
                    "projects.rescan.scanning",
                    folder = display_path(&folder, home_dir().as_deref())
                ),
                window,
                cx,
            );
        }
        self.rescan_generation += 1;
        let generation = self.rescan_generation;
        cx.spawn_in(window, async move |this, cx| {
            let scanned = cx
                .background_executor()
                .spawn(async move { rescan::scan(&folder) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_rescan(generation, scanned, manual, window, cx)
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn finish_rescan(
        &mut self,
        generation: u64,
        scanned: Scanned,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another rescan was asked for meanwhile.
        if generation != self.rescan_generation {
            return;
        }
        let (repos, truncated) = match scanned {
            Scanned::Repos { repos, truncated } => (repos, truncated),
            Scanned::Missing => {
                if manual {
                    toast::show(
                        ToastKind::Warn,
                        ui::t!("projects.add.error_missing"),
                        window,
                        cx,
                    );
                }
                return;
            }
        };
        let paths: Vec<PathBuf> = repos.iter().map(|repo| repo.path.clone()).collect();
        let new = projects::rescan_diff(&paths, &self.record.repos, &self.record.dismissed_found);
        self.found = repos
            .into_iter()
            .filter(|repo| new.contains(&repo.path))
            .collect();
        if manual {
            let text = if self.found.is_empty() {
                ui::t!("projects.rescan.none")
            } else {
                ui::i18n::t_count("projects.rescan.found", self.found.len() as u64, &[])
            };
            let text = rescan_toast_text(&text, truncated);
            let kind = if truncated {
                ToastKind::Warn
            } else {
                ToastKind::Info
            };
            toast::show(kind, text, window, cx);
        }
        self.push_chrome(cx);
        cx.notify();
    }

    /// The banner's Add: the dialog listing the new repositories, all ticked.
    pub(super) fn open_found_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.record.folder.clone() else {
            return;
        };
        if self.found.is_empty()
            || self
                .found_dialog
                .as_ref()
                .is_some_and(|dialog| !dialog.read(cx).layer_gone(window, cx))
        {
            return;
        }
        let weak = cx.weak_entity();
        let on_add: AddManyFn = Rc::new(move |paths, window, cx| {
            weak.update(cx, |session, cx| session.add_repos(paths, window, cx))
                .ok();
        });
        let label = display_path(&folder, home_dir().as_deref()).into();
        self.found_dialog = Some(rescan::open(
            &folder,
            label,
            &self.found,
            on_add,
            window,
            cx,
        ));
    }

    /// The banner's Dismiss: these repositories stay out of the banner until
    /// they are added by hand.
    pub(super) fn dismiss_found(&mut self, cx: &mut Context<Self>) {
        let id = self.record.id.clone();
        let paths: Vec<PathBuf> = self.found.drain(..).map(|repo| repo.path).collect();
        crate::update_settings(cx, |settings| {
            projects::dismiss_found(&mut settings.projects, &id, &paths);
        });
        self.push_chrome(cx);
        cx.notify();
    }

    /// Locate… on a missing repository: pick its new folder, which must be a
    /// repository root and not a linked worktree.
    pub(super) fn locate(&mut self, old: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let picked = pick_folder(ui::t!("welcome.init.open"), cx);
        let git = self.git.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = match picked.await {
                Browse::Picked(Some(path)) => path,
                Browse::Picked(None) | Browse::Cancelled => return,
                Browse::Failed(message) => {
                    this.update_in(cx, |_, window, cx| picker_failed(message, window, cx))
                        .ok();
                    return;
                }
            };
            let outcome = cx
                .background_executor()
                .spawn({
                    let picked = picked.clone();
                    async move {
                        match git {
                            Ok(git) => {
                                let opened =
                                    Repo::open(git, &picked).map(|repo| repo.root().to_path_buf());
                                locate_outcome(&picked, opened, git_core::is_linked_worktree)
                            }
                            Err(error) => LocateOutcome::Failed(error.to_string()),
                        }
                    }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_locate(old, picked, outcome, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The end of [`Self::locate`]: a repository root replaces the entry (the
    /// settings change turns the missing state into a live view), anything
    /// else is an error toast.
    pub(super) fn finish_locate(
        &mut self,
        old: PathBuf,
        picked: PathBuf,
        outcome: LocateOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let home = home_dir();
        let Some(root) = locate_root(outcome, &picked, home.as_deref(), window, cx) else {
            return;
        };
        let id = self.record.id.clone();
        let mut relocated = None;
        crate::update_settings(cx, |settings| {
            relocated = projects::relocate_repo(&mut settings.projects, &id, &old, &root);
        });
        let Some(relocated) = relocated else {
            return;
        };
        if relocated == Relocated::Duplicate {
            // The project has this folder already: the missing row stays.
            toast::show(
                ToastKind::Error,
                ui::t!("projects.add.error_duplicate", name = repo_name(&root)),
                window,
                cx,
            );
            return;
        }
        if relocated == Relocated::Unchanged {
            // The same folder: nothing in the record changes, so look at it again.
            self.probes.remove(&old);
            if self.current_path() == Some(old.as_path()) {
                self.begin_switch(old, window, cx);
            } else {
                self.probe_added(vec![old], window, cx);
            }
        }
        toast::show(
            ToastKind::Ok,
            ui::t!(
                "projects.repo.located",
                name = repo_name(&root),
                path = display_path(&root, home.as_deref())
            ),
            window,
            cx,
        );
    }
}
