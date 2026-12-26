//! The folder quick create would use, looked up on disk off the UI thread.

use std::path::{Path, PathBuf};

use gpui::Context;

use crate::worktree_path::worktree_path_for;

/// Everything the path depends on; comparing two needs no disk access.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PathRequest {
    pub(crate) base: PathBuf,
    pub(crate) template: String,
    pub(crate) repo: String,
    pub(crate) branch: String,
    /// The listed worktrees' folders, sorted.
    pub(crate) listed: Vec<PathBuf>,
    /// Applied reads of the list, so a finished reload checks the disk again.
    pub(crate) reads: u64,
}

impl PathRequest {
    /// The first candidate no listed worktree uses. No disk access.
    pub(crate) fn listed_path(&self) -> PathBuf {
        self.first_free(|_| false)
    }

    /// The first candidate that is also free on disk. Background only.
    pub(crate) fn free_path(&self) -> PathBuf {
        self.first_free(Path::exists)
    }

    fn first_free(&self, on_disk: impl Fn(&Path) -> bool) -> PathBuf {
        worktree_path_for(
            &self.base,
            &self.template,
            &self.repo,
            &self.branch,
            |path| self.is_listed(path) || on_disk(path),
        )
    }

    fn is_listed(&self, path: &Path) -> bool {
        self.listed.iter().any(|listed| listed == path)
    }

    fn same_folder_as(&self, other: &Self) -> bool {
        self.base == other.base
            && self.template == other.template
            && self.repo == other.repo
            && self.branch == other.branch
    }
}

/// One view's preview: the latest request and the answer to it.
#[derive(Default)]
pub(crate) struct PathPreview {
    request: Option<PathRequest>,
    found: Option<PathBuf>,
    generation: u64,
}

impl PathPreview {
    /// The path to show: the answer, or the listed candidate until it arrives.
    pub(crate) fn path(&self) -> Option<PathBuf> {
        self.found
            .clone()
            .or_else(|| self.request.as_ref().map(PathRequest::listed_path))
    }

    /// Takes the wanted request; `Some` generation when it has to be looked up.
    fn ask(&mut self, request: Option<PathRequest>) -> Option<u64> {
        if self.request == request {
            return None;
        }
        // The same folder checked again keeps the previous answer meanwhile.
        let keep = match (&self.request, &request, &self.found) {
            (Some(old), Some(new), Some(found)) => old.same_folder_as(new) && !new.is_listed(found),
            _ => false,
        };
        if !keep {
            self.found = None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.request = request;
        self.request.as_ref().map(|_| self.generation)
    }

    /// Whether the answer is for the latest request and was taken.
    fn answer(&mut self, generation: u64, path: PathBuf) -> bool {
        if generation != self.generation {
            return false;
        }
        self.found = Some(path);
        true
    }
}

/// Makes the preview at `slot` follow `request` (`None`: no path is shown).
/// Cheap for an unchanged request, so it may be called from render.
pub(crate) fn sync<V: 'static>(
    view: &mut V,
    slot: fn(&mut V) -> &mut PathPreview,
    request: Option<PathRequest>,
    cx: &mut Context<V>,
) {
    let Some(generation) = slot(view).ask(request.clone()) else {
        return;
    };
    let Some(request) = request else {
        return;
    };
    cx.spawn(async move |this, cx| {
        let path = cx
            .background_executor()
            .spawn(async move { request.free_path() })
            .await;
        this.update(cx, |view, cx| {
            if slot(view).answer(generation, path) {
                cx.notify();
            }
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(branch: &str, reads: u64) -> PathRequest {
        PathRequest {
            base: PathBuf::from("/w"),
            template: "{branch}".to_owned(),
            repo: "r".to_owned(),
            branch: branch.to_owned(),
            listed: Vec::new(),
            reads,
        }
    }

    #[test]
    fn an_answer_for_an_older_text_is_ignored() {
        let mut preview = PathPreview::default();
        let old = preview.ask(Some(request("a", 0))).unwrap();
        let new = preview.ask(Some(request("b", 0))).unwrap();
        assert!(!preview.answer(old, PathBuf::from("/w/a-2")));
        assert_eq!(preview.path(), Some(PathBuf::from("/w/b")));
        assert!(preview.answer(new, PathBuf::from("/w/b-2")));
        assert!(!preview.answer(old, PathBuf::from("/w/a-2")));
        assert_eq!(preview.path(), Some(PathBuf::from("/w/b-2")));
    }

    #[test]
    fn a_new_read_keeps_the_answer_until_it_is_listed() {
        let mut preview = PathPreview::default();
        let first = preview.ask(Some(request("a", 0))).unwrap();
        preview.answer(first, PathBuf::from("/w/a-2"));
        assert_eq!(preview.ask(Some(request("a", 0))), None);
        assert!(preview.ask(Some(request("a", 1))).is_some());
        assert_eq!(preview.path(), Some(PathBuf::from("/w/a-2")));
        let mut listed = request("a", 2);
        listed.listed = vec![PathBuf::from("/w/a-2")];
        assert!(preview.ask(Some(listed)).is_some());
        assert_eq!(preview.path(), Some(PathBuf::from("/w/a")));
    }
}
