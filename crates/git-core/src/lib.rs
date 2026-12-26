//! Repository access for the client.
//!
//! Opening a repository goes through [`GitRunner`]. The default engine is
//! in-process `gix` ([`GitEngine::Native`]); [`GitEngine::Cli`] still shells
//! out to `git rev-parse`. Mutations stay on the `git` executable so hooks,
//! credential helpers, LFS, `includeIf` configs and signing keep working
//! exactly as in the terminal. Further hot read paths (log, status, diff)
//! move onto the same runner without touching the UI.

pub mod activity;
mod branch_log;
mod child;
mod config;
mod conflict;
pub mod credential;
mod diff;
mod error;
mod git;
mod location;
mod log;
pub mod network;
pub mod oid;
mod ops;
mod process_tree;
mod refs;
mod runner;
mod scan;
pub mod ssh;
mod stash;
mod status;
mod submodule;
mod worktree;

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

pub use activity::{
    activity, civil_from_days, common_dir, days_from_civil, level, levels, my_email, today,
    Activity, DayCount,
};
pub use branch_log::BranchLog;
pub use config::{
    global_get, global_identity, set_global_identity, set_global_signing, ConfigScope, Identity,
};
pub use conflict::{
    ConflictGuard, ConflictKind, ConflictResolution, ConflictSegment, IndexStage, LineEnding,
    SaveOutcome, TextConflict,
};
pub use credential::Credential;
pub use diff::{
    ChangeKind, ChangedFile, CommitDetails, DiffLine, DiffOptions, DiffWhitespace, FileDiff,
    FileTexts, Hunk, LineKind,
};
pub use error::{Error, ErrorClass, Result};
pub use git::{Git, GitChoice, GitEngine, GitSource, GitVersion, Resolution};
pub use location::{is_linked_worktree, linked_worktree_main, probe_repo_path, PathProbe};
pub use log::{commits_on_day, CommitCount, CommitInfo, LogKiller, LogOptions, LogStream};
pub use oid::Oid;
pub use ops::{MergeOutcome, MergePreview, MergeType, Operation, PreviewUnavailable, ResetMode};
pub use refs::{Head, Ref, RefKind};
pub use runner::{DiscoveredRepo, GitRunner};
pub use scan::{find_repositories, FoundRepo, ScanOptions, ScanResult};
pub use stash::Stash;
pub use status::{
    set_warning_sink, ChangedEntry, ConflictSide, HeadCommit, HunkPick, WorkingFile, WorkingStatus,
    WorktreeFile, WorktreeText,
};
pub use submodule::{Submodule, SubmoduleState};
pub use worktree::Worktree;

/// An opened repository (work tree or bare).
#[derive(Debug, Clone)]
pub struct Repo {
    git: Arc<Git>,
    /// Top of the work tree, or the git dir for bare repositories.
    root: PathBuf,
    git_dir: PathBuf,
    /// `objects/info`, where the commit-graph lives.
    objects_info: PathBuf,
    bare: bool,
}

impl Repo {
    /// Open the repository containing `path`.
    pub fn open(git: Arc<Git>, path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        // Checked here so a missing folder is not reported as "not a git
        // repository" by the discovery engine.
        if !path.is_dir() {
            return Err(Error::PathNotFound {
                path: path.to_path_buf(),
            });
        }
        let found = git.discover(path)?;
        Ok(Self {
            git,
            root: found.root,
            git_dir: found.git_dir,
            objects_info: found.objects_info,
            bare: found.bare,
        })
    }

    /// Create a repository at `path` (`git init -q`) and open it.
    pub fn init(git: Arc<Git>, path: &Path) -> Result<Self> {
        Self::init_with(git, path, None, false)
    }

    /// Create a repository at `path` and open it.
    ///
    /// `branch` names the initial branch (`git init -b`), and
    /// `initial_commit_gitignore` creates an empty `.gitignore` (only when the
    /// folder has none) and commits just that file as "Initial commit". That
    /// commit needs a `user.name`/`user.email` from the user's git
    /// configuration; when it fails the repository itself still exists and the
    /// error is returned as git reported it.
    ///
    /// A folder that is already inside a working tree is not initialized
    /// again: git would reuse that repository and the "initial commit" would
    /// land in someone else's history. [`Error::AlreadyARepository`] names the
    /// root instead. A folder that does not exist yet counts as inside the
    /// work tree that `git init` would put it in.
    pub fn init_with(
        git: Arc<Git>,
        path: &Path,
        branch: Option<&str>,
        initial_commit_gitignore: bool,
    ) -> Result<Self> {
        Self::init_with_env(git, path, branch, initial_commit_gitignore, &[])
    }

    /// [`Repo::init_with`] with extra environment for the git commands.
    ///
    /// The tests use it to point git at a throw-away global configuration
    /// without touching the process environment (which is shared by every
    /// test thread).
    #[doc(hidden)]
    pub fn init_with_env(
        git: Arc<Git>,
        path: &Path,
        branch: Option<&str>,
        initial_commit_gitignore: bool,
        env: &[(&str, &str)],
    ) -> Result<Self> {
        if let FolderProbe::Repo { root, .. } | FolderProbe::Nested { root } =
            probe_folder(git.clone(), path)?
        {
            return Err(Error::AlreadyARepository { root });
        }

        let mut cmd = git.command();
        cmd.args(["init", "-q"]);
        if let Some(branch) = branch {
            cmd.args(["-b", branch]);
        }
        // The path may start with `-`; after `--` it is always the directory.
        let out = cmd
            .args(["--"])
            .arg(path)
            .envs(env.iter().copied())
            .output()
            .map_err(Error::Spawn)?;
        check_output(out, "init")?;
        let repo = Self::open(git, path)?;

        if initial_commit_gitignore {
            create_gitignore(&repo.root)?;
            let out = repo
                .command()
                .args(["add", "--", ".gitignore"])
                .envs(env.iter().copied())
                .output()
                .map_err(Error::Spawn)?;
            check_output(out, "add")?;
            // Only the `.gitignore`: whatever else the user staged in the
            // folder (if it was no repository, nothing could have been staged,
            // but the commit stays explicit about its content) must not end up
            // in this first commit.
            let out = repo
                .command()
                .args(["commit", "-q", "-m", "Initial commit", "--", ".gitignore"])
                .envs(env.iter().copied())
                .output()
                .map_err(Error::Spawn)?;
            check_output(out, "commit")?;
        }
        Ok(repo)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// When `FETCH_HEAD` was last written, i.e. the last fetch or pull. The file
    /// lives in the common git dir, so a linked worktree reports the same time
    /// as its main repository. `None` when nothing was ever fetched.
    pub fn last_fetch_time(&self) -> Option<std::time::SystemTime> {
        let common = std::fs::read_to_string(self.git_dir.join("commondir"))
            .ok()
            .map_or_else(|| self.git_dir.clone(), |rel| self.git_dir.join(rel.trim()));
        std::fs::metadata(common.join("FETCH_HEAD"))
            .and_then(|meta| meta.modified())
            .ok()
    }

    /// The version of the resolved `git` executable.
    pub(crate) fn git_version(&self) -> GitVersion {
        self.git.version()
    }

    /// A `git` command already pointed at this repository.
    pub(crate) fn command(&self) -> Command {
        let mut cmd = self.git.command();
        cmd.arg("-C").arg(&self.root);
        cmd
    }

    /// [`Repo::command`] for read-only queries that may run in the background
    /// (status, work-tree diffs): `GIT_OPTIONAL_LOCKS=0` stops git taking
    /// `index.lock` just to refresh the index's stat cache, which would make a
    /// `git commit` in the user's terminal fail with "index.lock: File exists".
    pub(crate) fn read_command(&self) -> Command {
        let mut cmd = self.command();
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
        cmd
    }

    /// Removes scratch index copies a crashed run left in the git dir (see
    /// `status::ScratchIndex`). Touches the file system: call off the UI thread.
    pub fn remove_stale_scratch_files(&self) -> usize {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        status::remove_stale_scratch_indexes(&self.git_dir, now)
    }

    /// Whether this is a bare repository (no work tree).
    pub(crate) fn is_bare(&self) -> bool {
        self.bare
    }

    /// Stream commits in date order, which still puts children before parents
    /// (all the graph layout needs) while interleaving branches by date, so the
    /// graph does not grow a lane per merge. Commits arrive as git produces
    /// them, so the first screen of history renders before the log finishes.
    pub fn log(&self, options: &LogOptions) -> Result<LogStream> {
        LogStream::spawn(self, options)
    }

    /// How many commits the history log will show: every branch, remote and
    /// tag, minus the stash. An empty repository counts 0.
    pub fn commit_count(&self) -> Result<u64> {
        self.commit_count_cancellable()?.wait()
    }

    /// Start the count without waiting, so the caller can kill it (the log
    /// beside it may be cancelled while this still walks a cold repository).
    pub fn commit_count_cancellable(&self) -> Result<CommitCount> {
        CommitCount::spawn(self)
    }

    /// Whether git keeps a commit-graph file for this repository.
    ///
    /// Without it `git log` must walk the whole history before
    /// printing the first commit (on git.git: ~2 s instead of ~0.1 s), so the
    /// app should call [`Repo::write_commit_graph`] in the background when
    /// this returns false.
    pub fn has_commit_graph(&self) -> bool {
        let info = &self.objects_info;
        info.join("commit-graph").is_file() || info.join("commit-graphs").is_dir()
    }

    /// Write (or refresh) the commit-graph file. Takes a few seconds on big
    /// repositories; run it off the UI thread.
    pub fn write_commit_graph(&self) -> Result<()> {
        let out = self
            .command()
            .args([
                "commit-graph",
                "write",
                "--reachable",
                "--split",
                "--no-progress",
            ])
            .output()
            .map_err(Error::Spawn)?;
        check_output(out, "commit-graph write").map(drop)
    }

    /// All branches, remote branches and tags.
    pub fn refs(&self) -> Result<Vec<Ref>> {
        refs::list(self)
    }

    /// What HEAD points at.
    pub fn head(&self) -> Result<Head> {
        refs::head(self)
    }

    /// The configured remotes, in git's order.
    pub fn remotes(&self) -> Result<Vec<String>> {
        refs::remotes(self)
    }

    /// The stash entries, newest first (`stash@{0}` first).
    pub fn stashes(&self) -> Result<Vec<Stash>> {
        stash::list(self)
    }

    /// The worktrees attached to this repository. The one this repository was
    /// opened in is marked `current`.
    pub fn worktrees(&self) -> Result<Vec<Worktree>> {
        worktree::list(self)
    }

    /// Checks out `branch` in a new worktree at `path`. The folder is created
    /// when it does not exist.
    pub fn add_worktree(&self, path: &Path, branch: &str) -> Result<()> {
        worktree::add(self, path, branch)
    }

    /// Creates `branch` at `start` and checks it out in a new worktree at
    /// `path`.
    pub fn add_worktree_for_new_branch(&self, path: &Path, branch: &str, start: Oid) -> Result<()> {
        worktree::add_new_branch(self, path, branch, start)
    }

    /// Creates the local branch `local_branch` tracking `remote_branch` (e.g.
    /// `origin/feature`) and checks it out in a new worktree at `path`.
    pub fn add_worktree_tracking(
        &self,
        path: &Path,
        local_branch: &str,
        remote_branch: &str,
    ) -> Result<()> {
        worktree::add_tracking(self, path, local_branch, remote_branch)
    }

    /// Removes the worktree at `path`. `force` discards its local changes.
    pub fn remove_worktree(&self, path: &Path, force: bool) -> Result<()> {
        worktree::remove(self, path, force)
    }

    /// Locks the worktree at `path`; `reason` is kept by git.
    pub fn lock_worktree(&self, path: &Path, reason: Option<&str>) -> Result<()> {
        worktree::lock(self, path, reason)
    }

    /// Unlocks the worktree at `path`.
    pub fn unlock_worktree(&self, path: &Path) -> Result<()> {
        worktree::unlock(self, path)
    }

    /// Moves the worktree at `from` to `to`. The main worktree cannot move.
    pub fn move_worktree(&self, from: &Path, to: &Path) -> Result<()> {
        worktree::relocate(self, from, to)
    }

    /// Drops the records of worktrees whose folders are gone.
    pub fn prune_worktrees(&self) -> Result<()> {
        worktree::prune(self)
    }

    /// The submodules recorded in `.gitmodules`.
    pub fn submodules(&self) -> Result<Vec<Submodule>> {
        submodule::list(self)
    }

    /// One commit's full message, author and committer.
    pub fn commit_details(&self, oid: Oid) -> Result<CommitDetails> {
        diff::details(self, oid)
    }

    /// The files `oid` changed, against its first parent (the empty tree for
    /// a root commit).
    pub fn commit_changes(&self, oid: Oid) -> Result<Vec<ChangedFile>> {
        diff::changes(self, oid)
    }

    /// The unified diff of one file in `oid`, against its first parent.
    ///
    /// `old_path` is the parent's path for a rename or a copy.
    pub fn file_diff(&self, oid: Oid, path: &str, old_path: Option<&str>) -> Result<FileDiff> {
        diff::file_diff(self, oid, path, old_path)
    }

    /// [`Repo::file_diff`] with the context and whitespace options chosen in
    /// Diff & merge settings.
    pub fn file_diff_with(
        &self,
        oid: Oid,
        path: &str,
        old_path: Option<&str>,
        options: DiffOptions,
    ) -> Result<FileDiff> {
        diff::file_diff_with(self, oid, path, old_path, options)
    }

    /// The old and new text of one file, for syntax highlighting.
    pub fn file_texts(&self, oid: Oid, path: &str, old_path: Option<&str>) -> Result<FileTexts> {
        diff::file_texts(self, oid, path, old_path)
    }

    /// Everything the local-changes view shows: HEAD, the branch, staged and
    /// unstaged files with their line counts.
    pub fn working_status(&self) -> Result<WorkingStatus> {
        status::status(self)
    }

    /// The paths with local changes, staged or not, without line counts. The
    /// worktree page uses it for each worktree's changed count and file list.
    pub fn changed_paths(&self) -> Result<Vec<String>> {
        status::changed_paths(self)
    }

    /// Like [`Repo::changed_paths`], with a status letter per path
    /// (`M A D U R ?`; a rename lists the new path).
    pub fn changed_entries(&self) -> Result<Vec<ChangedEntry>> {
        status::changed_entries(self)
    }

    /// The first line of the commit message of each of `ids`, in one git
    /// process. Ids git does not know are left out.
    pub fn head_summaries(&self, ids: &[Oid]) -> Result<std::collections::HashMap<Oid, String>> {
        branch_log::head_summaries(self, ids)
    }

    /// The branch the worktree page treats as the main line (see the
    /// settings: origin/HEAD's local branch, else `main`, `master`, the
    /// current branch); `None` when nothing qualifies.
    pub fn main_line(&self) -> Result<Option<String>> {
        refs::main_line(self)
    }

    /// The first-parent history of `branch` (local or `<remote>/<name>`) down
    /// to and including the point where it left `main`, plus merge info.
    /// `main` is a local branch name; for a remote branch the same branch of
    /// its remote is used when it exists. At most `limit` commits.
    pub fn branch_log(&self, branch: &str, main: Option<&str>, limit: usize) -> Result<BranchLog> {
        branch_log::branch_log(self, branch, main, limit)
    }

    /// Whether the local branch `branch` is merged into the main line `main`
    /// (a local branch name). Looks at the local main and its remote-tracking
    /// copies, and accepts squash and rebase merges when git is 2.39 or newer
    /// and the patches match exactly. A branch is never merged into itself.
    /// Read-only.
    pub fn branch_merged(&self, branch: &str, main: &str) -> Result<bool> {
        branch_log::branch_merged(self, branch, main)
    }

    /// Adds `paths` to the index (new files, modifications and deletions).
    pub fn stage(&self, paths: &[String]) -> Result<()> {
        status::stage(self, paths)
    }

    /// Resolves a conflicted `path` by taking one side of the merge whole and
    /// staging it (or deleting the file when that side deleted it).
    pub fn resolve_take(&self, path: &str, side: ConflictSide) -> Result<()> {
        status::resolve_take(self, path, side)
    }

    /// Loads the conflict at `path`: the sides and their segments for a text
    /// conflict, or the kind for one that can only be resolved by picking a side.
    pub fn conflict(&self, path: &str) -> Result<ConflictKind> {
        conflict::conflict(self, path)
    }

    /// Saves `content` (the clean, index form) as the resolution of `path`:
    /// hashes it, replaces the conflict stages with it and checks the file out
    /// through git's conversions (`eol`, smudge filters). Writes nothing when
    /// the path left the conflict `guard` (from the loaded [`TextConflict`])
    /// describes or its work-tree file changed since; see [`SaveOutcome`].
    pub fn save_resolution(
        &self,
        path: &str,
        content: &str,
        guard: &ConflictGuard,
    ) -> Result<SaveOutcome> {
        conflict::save_resolution(self, path, content, guard)
    }

    /// Removes `paths` from the index, leaving the work tree alone.
    pub fn unstage(&self, paths: &[String]) -> Result<()> {
        status::unstage(self, paths)
    }

    /// Restores `tracked` files from the index and deletes `untracked` ones.
    ///
    /// Git never deletes a nested repository: such a path stays as it is and
    /// is reported as [`Error::NotRemoved`], while the others are deleted.
    pub fn discard(&self, tracked: &[String], untracked: &[String]) -> Result<()> {
        status::discard(self, tracked, untracked)
    }

    /// Throws away the index, tracked edits and untracked files.
    pub fn discard_all(&self) -> Result<()> {
        status::discard_all(self)
    }

    /// One file's work-tree diff (index to work tree).
    pub fn unstaged_diff(&self, path: &str, old_path: Option<&str>) -> Result<FileDiff> {
        status::unstaged_diff(self, path, old_path)
    }

    /// [`Repo::unstaged_diff`] with the Diff & merge options.
    pub fn unstaged_diff_with(
        &self,
        path: &str,
        old_path: Option<&str>,
        options: DiffOptions,
    ) -> Result<FileDiff> {
        status::unstaged_diff_with(self, path, old_path, options)
    }

    /// One file's index diff (HEAD to index).
    pub fn staged_diff(&self, path: &str, old_path: Option<&str>) -> Result<FileDiff> {
        status::staged_diff(self, path, old_path)
    }

    /// [`Repo::staged_diff`] with the Diff & merge options.
    pub fn staged_diff_with(
        &self,
        path: &str,
        old_path: Option<&str>,
        options: DiffOptions,
    ) -> Result<FileDiff> {
        status::staged_diff_with(self, path, old_path, options)
    }

    /// An untracked file as an all-additions diff.
    pub fn untracked_diff(&self, path: &str) -> Result<FileDiff> {
        status::untracked_diff(self, path)
    }

    /// A work-tree file (repo-relative `path`) read for display, with the same
    /// size cap and binary check as [`Self::untracked_diff`].
    pub fn worktree_file(&self, path: &str) -> Result<WorktreeFile> {
        status::worktree_file(self, path)
    }

    /// Stages the picked hunks/lines of one unstaged file.
    pub fn stage_selection(
        &self,
        file: &WorkingFile,
        diff: &FileDiff,
        picks: &[HunkPick],
    ) -> Result<()> {
        status::stage_selection(self, file, diff, picks)
    }

    /// Unstages the picked hunks/lines of one staged file.
    pub fn unstage_selection(
        &self,
        file: &WorkingFile,
        diff: &FileDiff,
        picks: &[HunkPick],
    ) -> Result<()> {
        status::unstage_selection(self, file, diff, picks)
    }

    /// Commits the index, or rewrites HEAD with `amend`. Returns the new
    /// commit.
    pub fn commit(&self, message: &str, amend: bool) -> Result<Oid> {
        status::commit(self, message, amend)
    }

    /// HEAD's commit, or `None` while the branch is unborn.
    pub fn head_commit(&self) -> Result<Option<HeadCommit>> {
        status::head_commit(self)
    }

    // ---- ref and history operations (stage 7) -------------------------

    /// Checks out a local branch.
    pub fn checkout_branch(&self, name: &str) -> Result<()> {
        ops::checkout_branch(self, name)
    }

    /// Checks out a commit with a detached HEAD (a tag or an older commit).
    pub fn checkout_detached(&self, oid: Oid) -> Result<()> {
        ops::checkout_detached(self, oid)
    }

    /// Checks out a remote branch, creating a local tracking branch when one
    /// with the same leaf name does not exist yet.
    pub fn checkout_remote(&self, remote_ref: &str) -> Result<()> {
        ops::checkout_remote(self, remote_ref)
    }

    /// Creates a branch at `start`; `checkout` switches to it straight away.
    pub fn create_branch(&self, name: &str, start: Oid, checkout: bool) -> Result<()> {
        ops::create_branch(self, name, start, checkout)
    }

    pub fn rename_branch(&self, old: &str, new: &str) -> Result<()> {
        ops::rename_branch(self, old, new)
    }

    /// Deletes a local branch; `force` also drops unmerged commits.
    pub fn delete_branch(&self, name: &str, force: bool) -> Result<()> {
        ops::delete_branch(self, name, force)
    }

    /// Creates a lightweight tag, or an annotated (and optionally signed) one
    /// when `message` is given.
    pub fn create_tag(
        &self,
        name: &str,
        target: Oid,
        message: Option<&str>,
        sign: bool,
    ) -> Result<()> {
        ops::create_tag(self, name, target, message, sign)
    }

    pub fn rename_tag(&self, old: &str, new: &str) -> Result<()> {
        ops::rename_tag(self, old, new)
    }

    pub fn delete_tag(&self, name: &str) -> Result<()> {
        ops::delete_tag(self, name)
    }

    pub fn add_remote(&self, name: &str, url: &str) -> Result<()> {
        ops::add_remote(self, name, url)
    }

    pub fn set_remote_url(&self, name: &str, url: &str) -> Result<()> {
        ops::set_remote_url(self, name, url)
    }

    pub fn rename_remote(&self, old: &str, new: &str) -> Result<()> {
        ops::rename_remote(self, old, new)
    }

    pub fn remove_remote(&self, name: &str) -> Result<()> {
        ops::remove_remote(self, name)
    }

    /// The fetch URL of `name`, or `None` when no such remote is configured.
    pub fn remote_url(&self, name: &str) -> Result<Option<String>> {
        ops::remote_url(self, name)
    }

    /// Every push URL of `name`: one per `remote.<name>.pushurl` entry, or the
    /// fetch URL when none is set (git's own `get-url --push` semantics).
    /// Empty when no such remote is configured.
    pub fn remote_push_urls(&self, name: &str) -> Result<Vec<String>> {
        ops::remote_push_urls(self, name)
    }

    /// Merges `branch` into HEAD. Conflicts are an outcome
    /// ([`MergeOutcome::Stopped`]) and leave the merge in progress.
    pub fn merge(&self, branch: &str, ty: MergeType) -> Result<MergeOutcome> {
        ops::merge(self, branch, ty)
    }

    /// Predicts merging `branch` into HEAD without touching the work tree or
    /// the index.
    pub fn merge_preview(&self, branch: &str) -> Result<MergePreview> {
        ops::merge_preview(self, branch)
    }

    /// Abandons the merge or squash in progress.
    pub fn merge_abort(&self) -> Result<()> {
        ops::merge_abort(self)
    }

    /// The merge / rebase / cherry-pick / revert the repository is stopped in.
    pub fn operation(&self) -> Result<Operation> {
        ops::operation(self)
    }

    /// The name of the branch being merged, from the first line of
    /// `.git/MERGE_MSG` (`Merge branch 'X'`, `Merge remote-tracking branch
    /// 'X'`, optionally followed by ` of <url>`/` into <name>`). `None` when
    /// there is no message or it has another shape.
    pub fn merge_heading(&self) -> Result<Option<String>> {
        ops::merge_heading(self)
    }

    /// The prepared commit message of the operation in progress: `MERGE_MSG`
    /// for a merge, `SQUASH_MSG` for a squash, without comment lines (per
    /// `core.commentChar`). `None` for any other state. `operation` is the
    /// already-known [`Repo::operation`].
    pub fn prepared_message(&self, operation: Operation) -> Result<Option<String>> {
        ops::prepared_message(self, operation)
    }

    /// `(merge_heading, prepared_message)` for the known `operation`, reading
    /// the message file once. The heading is only set for a merge.
    pub fn merge_info(&self, operation: Operation) -> Result<(Option<String>, Option<String>)> {
        ops::merge_info(self, operation)
    }

    /// Applies `oid` on top of HEAD; a conflict is aborted and returned.
    /// Refused, changing nothing, while another operation is unfinished.
    pub fn cherry_pick(&self, oid: Oid) -> Result<()> {
        ops::cherry_pick(self, oid)
    }

    /// Reverts `oid` with a new commit; a conflict is aborted and returned.
    /// Refused, changing nothing, while another operation is unfinished.
    pub fn revert(&self, oid: Oid) -> Result<()> {
        ops::revert(self, oid)
    }

    /// Moves HEAD to `oid`, rewriting the index and work tree per `mode`.
    pub fn reset(&self, oid: Oid, mode: ResetMode) -> Result<()> {
        ops::reset(self, oid, mode)
    }

    /// Stashes all local changes including untracked files; `false` when no
    /// stash was created: a clean work tree, or only submodule changes.
    pub fn stash_save(&self, message: Option<&str>) -> Result<bool> {
        ops::stash_save(self, message)
    }

    pub fn stash_apply(&self, index: usize) -> Result<()> {
        ops::stash_apply(self, index)
    }

    pub fn stash_pop(&self, index: usize) -> Result<()> {
        ops::stash_pop(self, index)
    }

    /// Pops a stash, restoring which changes were staged. A pop that cannot
    /// rebuild the index falls back to a plain pop (changes unstaged, not lost).
    pub fn stash_pop_keep_index(&self, index: usize) -> Result<()> {
        ops::stash_pop_keep_index(self, index)
    }

    pub fn stash_drop(&self, index: usize) -> Result<()> {
        ops::stash_drop(self, index)
    }

    /// `user.signingkey`, for the tag dialog's signing option.
    pub fn signing_key(&self) -> Result<Option<String>> {
        ops::signing_key(self)
    }

    /// The subjects of the commits in `base..head`, oldest first (the 500
    /// newest at most): the prefill of a pull request's description.
    pub fn commit_subjects(&self, base: &str, head: &str) -> Result<Vec<String>> {
        ops::commit_subjects(self, base, head)
    }

    /// `(ahead, behind)`: the commits `head` has that `base` lacks, and the
    /// commits `base` has that `head` lacks.
    pub fn ahead_behind(&self, base: &str, head: &str) -> Result<(usize, usize)> {
        ops::ahead_behind(self, base, head)
    }

    /// The default branch of `remote` as `refs/remotes/<remote>/HEAD` records
    /// it, `None` when that pointer is missing.
    pub fn remote_default_branch(&self, remote: &str) -> Result<Option<String>> {
        ops::remote_default_branch(self, remote)
    }
}

/// What the "Open from folder" dialog found at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderProbe {
    /// The path does not exist, or is not a directory.
    Missing,
    /// The path exists but is inside no git working tree.
    Plain,
    /// The path is the root of a work tree (or a bare repository).
    Repo {
        root: PathBuf,
        /// The checked-out branch; `None` for a detached HEAD.
        branch: Option<String>,
        commits: u64,
    },
    /// The path is inside a work tree whose root is `root`.
    Nested { root: PathBuf },
}

/// Inspect `path` for the Open dialog without changing anything.
///
/// Paths that simply are not repositories (a folder outside a work tree, a
/// missing folder) are answers, not errors; only git failures that leave the
/// question open are returned as `Err`.
pub fn probe_folder(git: Arc<Git>, path: &Path) -> Result<FolderProbe> {
    if !path.is_dir() {
        // A folder that does not exist yet could still be created by `git
        // init`; when the closest folder that does exist lies in a working
        // tree, the new repository would be nested inside it. Reporting it
        // like any other folder inside a repository keeps the dialogs and
        // `init_with` on one classification.
        if path.exists() {
            return Ok(FolderProbe::Missing);
        }
        return match nearest_existing_dir(path) {
            Some(dir) => match Repo::open(git, dir) {
                Ok(repo) => Ok(FolderProbe::Nested {
                    root: repo.root().to_path_buf(),
                }),
                Err(Error::NotARepository { .. }) | Err(Error::PathNotFound { .. }) => {
                    Ok(FolderProbe::Missing)
                }
                Err(error) => Err(error),
            },
            None => Ok(FolderProbe::Missing),
        };
    }
    let repo = match Repo::open(git, path) {
        Ok(repo) => repo,
        Err(Error::PathNotFound { .. }) => return Ok(FolderProbe::Missing),
        Err(Error::NotARepository { .. }) => return Ok(FolderProbe::Plain),
        Err(error) => return Err(error),
    };
    let root = repo.root().to_path_buf();
    if !same_path(path, &root) {
        return Ok(FolderProbe::Nested { root });
    }
    // HEAD of an empty repository is an unborn branch and still has a name.
    let branch = match repo.head()? {
        Head::Branch { name, .. } => Some(name),
        Head::Detached(_) => None,
    };
    let commits = repo.commit_count()?;
    Ok(FolderProbe::Repo {
        root,
        branch,
        commits,
    })
}

/// Writes an empty `.gitignore` unless the folder already has one, in which
/// case the user's file is left exactly as it is (and committed as such).
fn create_gitignore(root: &Path) -> Result<()> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(".gitignore"))
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// `path` or its closest ancestor that still is a directory.
fn nearest_existing_dir(path: &Path) -> Option<&Path> {
    let mut current = Some(path);
    while let Some(dir) = current {
        if dir.is_dir() {
            return Some(dir);
        }
        current = dir.parent();
    }
    None
}

/// Whether two paths name the same directory, following symlinks where they
/// exist. `git rev-parse --show-toplevel` may print a symlinked path, so the
/// comparison cannot be textual.
fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// `out` if git succeeded, otherwise git's own message as an error.
pub(crate) fn check_output(out: Output, command: &'static str) -> Result<Output> {
    if out.status.success() {
        Ok(out)
    } else {
        Err(Error::Git {
            command,
            code: out.status.code(),
            stderr: decode_bytes(out.stderr),
        })
    }
}

/// Decode bytes git wrote. Valid UTF-8 is moved into the `String`; only
/// invalid bytes pay for a lossy copy, and those become U+FFFD.
pub(crate) fn decode_bytes(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    }
}

#[cfg(test)]
mod decode_tests {
    use super::decode_bytes;

    #[test]
    fn valid_utf8_is_returned_unchanged() {
        assert_eq!(
            decode_bytes(b"refs/heads/main\n".to_vec()),
            "refs/heads/main\n"
        );
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        let text = decode_bytes(vec![b'a', 0xff, b'b']);
        assert_eq!(text, "a\u{FFFD}b");
    }
}
