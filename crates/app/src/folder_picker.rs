//! The native folder picker behind every Browse and Locate… button, and the
//! check of the folder a Locate… pick found.

use std::path::{Path, PathBuf};

use gpui::{App, PathPromptOptions, SharedString, Window};

use git_core::Error;
use ui::{toast, ToastKind};

use crate::format::{display_path, same_path};

/// What a folder picker answer means for the caller.
pub(crate) enum Browse {
    Picked(Option<PathBuf>),
    Cancelled,
    Failed(String),
}

/// Opens the native folder picker.
pub(crate) fn pick_folder(
    prompt: SharedString,
    cx: &mut App,
) -> impl std::future::Future<Output = Browse> {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(prompt),
    });
    async move {
        match receiver.await {
            Ok(Ok(Some(paths))) => Browse::Picked(paths.into_iter().next()),
            Ok(Ok(None)) => Browse::Cancelled,
            Ok(Err(error)) => Browse::Failed(error.to_string()),
            Err(error) => Browse::Failed(error.to_string()),
        }
    }
}

/// No xdg portal, no picker: says so in a toast.
pub(crate) fn picker_failed(message: String, window: &mut Window, cx: &mut App) {
    toast::show(
        ToastKind::Error,
        ui::t!("welcome.open.picker_failed", message = message),
        window,
        cx,
    );
}

/// What the background check of a Locate… pick found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LocateOutcome {
    /// The picked folder is itself a repository root.
    Repository(PathBuf),
    /// Not a repository, or only inside one (a parent dotfiles repository).
    NotRepository,
    /// The pick is a linked worktree; Recent lists main repositories only.
    LinkedWorktree,
    /// Git could not be started or failed; carries the error text.
    Failed(String),
}

/// Classifies the result of `Repo::open(picked)`: the picked folder itself must be
/// the repository root (the same rule as [`crate::recent_state::classify`]),
/// because `Repo::open` searches upward and would accept an enclosing repository.
pub(crate) fn locate_outcome(
    picked: &Path,
    opened: Result<PathBuf, Error>,
    is_worktree: impl Fn(&Path) -> bool,
) -> LocateOutcome {
    match opened {
        Ok(root) if !same_path(&root, picked) => LocateOutcome::NotRepository,
        Ok(root) if is_worktree(&root) => LocateOutcome::LinkedWorktree,
        Ok(root) => LocateOutcome::Repository(root),
        Err(Error::NotARepository { .. }) => LocateOutcome::NotRepository,
        Err(other) => LocateOutcome::Failed(other.to_string()),
    }
}

/// The repository root a Locate… pick leads to; any other outcome is an error
/// toast about `picked` and `None`.
pub(crate) fn locate_root(
    outcome: LocateOutcome,
    picked: &Path,
    home: Option<&Path>,
    window: &mut Window,
    cx: &mut App,
) -> Option<PathBuf> {
    let message = match outcome {
        LocateOutcome::Repository(root) => return Some(root),
        LocateOutcome::NotRepository => ui::t!(
            "welcome.recent.toast.locate_not_repo",
            path = display_path(picked, home)
        ),
        LocateOutcome::LinkedWorktree => ui::t!(
            "welcome.recent.toast.locate_worktree",
            path = display_path(picked, home)
        ),
        LocateOutcome::Failed(error) => {
            ui::t!("welcome.recent.toast.locate_failed", error = error)
        }
    };
    toast::show(ToastKind::Error, message, window, cx);
    None
}

#[cfg(test)]
mod tests;
