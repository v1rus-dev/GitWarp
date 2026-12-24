//! Ref and history operations: checkout, branches, tags, remotes, merge (with a
//! conflict preview), cherry-pick, revert, reset and the stash.
//!
//! All of them run the `git` CLI, like the read paths, so hooks, signing
//! configuration and credential helpers keep working. The UI only sees plain
//! [`Result`]s and turns git's own message into the error banner.

use std::process::Output;

use crate::child::run_with_stdin;
use crate::{check_output, Error, GitVersion, Oid, Repo, Result};

/// How much of the work tree and index `git reset` rewrites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetMode {
    /// Moves HEAD only; index and work tree stay as they are.
    Soft,
    /// Moves HEAD and resets the index; the work tree keeps its files.
    Mixed,
    /// Moves HEAD, the index and the work tree: local changes are lost.
    Hard,
}

impl ResetMode {
    pub fn flag(self) -> &'static str {
        match self {
            ResetMode::Soft => "--soft",
            ResetMode::Mixed => "--mixed",
            ResetMode::Hard => "--hard",
        }
    }
}

/// Checks out a local branch.
pub(crate) fn checkout_branch(repo: &Repo, name: &str) -> Result<()> {
    run(repo, &["switch", name], "switch")
}

/// Checks out a commit with a detached HEAD.
pub(crate) fn checkout_detached(repo: &Repo, oid: Oid) -> Result<()> {
    let oid = oid.to_string();
    run(repo, &["switch", "--detach", &oid], "switch --detach")
}

/// Checks out a remote branch as its local counterpart.
///
/// A missing local branch is created with `git switch --track`. An existing
/// one is switched to, fast-forwarded to the remote when it is strictly behind,
/// and gets an upstream only when it has none: an existing upstream and any
/// local commits are never overwritten.
///
/// The local name is the remote ref without its remote prefix. Remotes can be
/// named anything (`upstream`, …) and branch names may contain `/`, so the
/// prefix is matched against the configured remotes rather than the first `/`.
pub(crate) fn checkout_remote(repo: &Repo, remote_ref: &str) -> Result<()> {
    let local = remote_branch_leaf(repo, remote_ref)?;
    if !has_local_branch(repo, &local)? {
        return run(repo, &["switch", "--track", remote_ref], "switch --track");
    }
    // A branch checked out in another worktree makes git itself fail here; the
    // shell's "open that worktree" dialog handles the error.
    checkout_branch(repo, &local)?;
    let local_ref = format!("refs/heads/{local}");
    let remote = format!("refs/remotes/{remote_ref}");
    if is_ancestor(repo, &local_ref, &remote)? && !is_ancestor(repo, &remote, &local_ref)? {
        run(repo, &["merge", "--ff-only", &remote], "merge --ff-only")?;
    }
    if !has_upstream(repo, &local)? {
        run(
            repo,
            &["branch", "--set-upstream-to", &remote, &local],
            "branch --set-upstream-to",
        )?;
    }
    Ok(())
}

/// The local branch name of a remote ref: `origin/fix/x` becomes `fix/x`.
///
/// The remote prefix is the longest configured remote that matches, so a
/// remote called `upstream` and branches with `/` in their names both work.
fn remote_branch_leaf(repo: &Repo, remote_ref: &str) -> Result<String> {
    let remotes = repo.remotes()?;
    let remote = remotes
        .iter()
        .filter(|remote| {
            remote_ref
                .strip_prefix(remote.as_str())
                .is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'))
        })
        .max_by_key(|remote| remote.len());
    Ok(match remote {
        Some(remote) => remote_ref[remote.len() + 1..].to_owned(),
        // Not a configured remote (or still loading): keep the old first-`/`
        // split so a stale tracking ref still checks out somewhere sensible.
        None => remote_ref
            .split_once('/')
            .map_or(remote_ref, |(_, leaf)| leaf)
            .to_owned(),
    })
}

/// Whether `ancestor` is an ancestor of `descendant` (`git merge-base`).
fn is_ancestor(repo: &Repo, ancestor: &str, descendant: &str) -> Result<bool> {
    let out = repo
        .command()
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .output()
        .map_err(Error::Spawn)?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failure("merge-base --is-ancestor", out)),
    }
}

/// Whether a local branch has any upstream configured.
fn has_upstream(repo: &Repo, branch: &str) -> Result<bool> {
    let out = repo
        .command()
        .args([
            "for-each-ref",
            "--format=%(upstream)",
            &format!("refs/heads/{branch}"),
        ])
        .output()
        .map_err(Error::Spawn)?;
    let out = check_output(out, "for-each-ref")?;
    Ok(!String::from_utf8_lossy(&out.stdout).trim().is_empty())
}

fn has_local_branch(repo: &Repo, name: &str) -> Result<bool> {
    let out = repo
        .command()
        .args(["rev-parse", "-q", "--verify", &format!("refs/heads/{name}")])
        .output()
        .map_err(Error::Spawn)?;
    Ok(out.status.success())
}

/// Creates `name` at `start`, and optionally switches to it.
pub(crate) fn create_branch(repo: &Repo, name: &str, start: Oid, checkout: bool) -> Result<()> {
    let start = start.to_string();
    if checkout {
        run(repo, &["switch", "-c", name, &start], "switch -c")
    } else {
        run(repo, &["branch", name, &start], "branch")
    }
}

/// Renames a local branch, moving it when it is the checked-out one.
pub(crate) fn rename_branch(repo: &Repo, old: &str, new: &str) -> Result<()> {
    run(repo, &["branch", "-m", old, new], "branch -m")
}

/// Deletes a local branch. `force` drops unmerged commits with it.
pub(crate) fn delete_branch(repo: &Repo, name: &str, force: bool) -> Result<()> {
    let flag = if force { "-D" } else { "-d" };
    let command = if force { "branch -D" } else { "branch -d" };
    run(repo, &["branch", flag, name], command)
}

/// Creates a lightweight tag, or an annotated/signed one when `message` is
/// given. A signed tag also needs a message; the signing key comes from git's
/// own configuration.
pub(crate) fn create_tag(
    repo: &Repo,
    name: &str,
    target: Oid,
    message: Option<&str>,
    sign: bool,
) -> Result<()> {
    let target = target.to_string();
    match (message, sign) {
        (Some(message), true) => run(repo, &["tag", "-s", "-m", message, name, &target], "tag -s"),
        (Some(message), false) => run(repo, &["tag", "-a", "-m", message, name, &target], "tag -a"),
        // `tag.gpgSign` would turn this into a signed tag without a message.
        (None, _) => run(repo, &["tag", "--no-sign", name, &target], "tag"),
    }
}

/// Renames a tag. A lightweight tag stays lightweight; an annotated one keeps
/// its message byte for byte but gets a new tagger. The old signature is
/// dropped; the new tag is signed only if git's `tag.gpgSign` says so.
pub(crate) fn rename_tag(repo: &Repo, old: &str, new: &str) -> Result<()> {
    let out = repo
        .command()
        .args([
            "for-each-ref",
            "--format=%(objecttype)%1f%(objectname)%1f%(*objectname)%1f%(contents)",
            &format!("refs/tags/{old}"),
        ])
        .output()
        .map_err(Error::Spawn)?;
    let out = check_output(out, "for-each-ref")?;
    // Bytes, not text: the message has to reach the new tag unchanged.
    let mut fields = out.stdout.splitn(4, |&byte| byte == 0x1f);
    let mut field = || fields.next().unwrap_or_default();
    let object_type = field();
    let object = String::from_utf8_lossy(field());
    let peeled = String::from_utf8_lossy(field());
    let contents = field();
    if object.is_empty() {
        return Err(Error::Git {
            command: "for-each-ref",
            code: Some(1),
            stderr: format!("tag {old} not found"),
        });
    }
    let target = if peeled.is_empty() { object } else { peeled };
    let target = Oid::from_hex(&target).ok_or(Error::Parse("tag target"))?;
    if object_type == b"tag" {
        // `for-each-ref` ends the record with a line break of its own.
        let contents = contents.strip_suffix(b"\n").unwrap_or(contents);
        annotate_tag(repo, new, target, unsigned_message(contents))?;
    } else {
        create_tag(repo, new, target, None, false)?;
    }
    delete_tag(repo, old)
}

/// Creates an annotated tag with exactly `message`: no clean-up, so lines that
/// start with `#` stay.
fn annotate_tag(repo: &Repo, name: &str, target: Oid, message: &[u8]) -> Result<()> {
    let mut input = message.to_vec();
    // A signature is appended to the message and is only found at the start of
    // a line.
    if !input.is_empty() && !input.ends_with(b"\n") {
        input.push(b'\n');
    }
    let target = target.to_string();
    let (out, written) = run_with_stdin(
        repo.command()
            .args(["tag", "-a", "--cleanup=verbatim", "-F", "-", name, &target]),
        &input,
    )?;
    check_output(out, "tag -a")?;
    written.map_err(Error::Io)
}

/// `contents` of a tag object without its signature, which starts at the last
/// line that opens one, as git reads it. Done here because git before 2.34 does
/// not know SSH signatures.
fn unsigned_message(contents: &[u8]) -> &[u8] {
    const HEADERS: [&[u8]; 4] = [
        b"-----BEGIN PGP SIGNATURE-----",
        b"-----BEGIN PGP MESSAGE-----",
        b"-----BEGIN SIGNED MESSAGE-----",
        b"-----BEGIN SSH SIGNATURE-----",
    ];
    let mut end = contents.len();
    let mut start = 0;
    for line in contents.split_inclusive(|&byte| byte == b'\n') {
        if HEADERS.iter().any(|header| line.starts_with(header)) {
            end = start;
        }
        start += line.len();
    }
    &contents[..end]
}

pub(crate) fn delete_tag(repo: &Repo, name: &str) -> Result<()> {
    run(repo, &["tag", "-d", name], "tag -d")
}

pub(crate) fn add_remote(repo: &Repo, name: &str, url: &str) -> Result<()> {
    run(repo, &["remote", "add", name, url], "remote add")
}

pub(crate) fn set_remote_url(repo: &Repo, name: &str, url: &str) -> Result<()> {
    run(repo, &["remote", "set-url", name, url], "remote set-url")
}

pub(crate) fn rename_remote(repo: &Repo, old: &str, new: &str) -> Result<()> {
    run(repo, &["remote", "rename", old, new], "remote rename")
}

pub(crate) fn remove_remote(repo: &Repo, name: &str) -> Result<()> {
    run(repo, &["remote", "remove", name], "remote remove")
}

/// The fetch URL of a configured remote, or `None` when the name is unknown.
pub(crate) fn remote_url(repo: &Repo, name: &str) -> Result<Option<String>> {
    let out = repo
        .command()
        .args(["remote", "get-url", name])
        .output()
        .map_err(Error::Spawn)?;
    if !out.status.success() {
        return Ok(None);
    }
    let url = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((!url.is_empty()).then_some(url))
}

/// Every push URL of a configured remote, one per `remote.<name>.pushurl`
/// entry. Git answers with the fetch URL when no `pushurl` is set, and so does
/// this: the list is never empty for a configured remote. An unknown name
/// gives an empty list.
pub(crate) fn remote_push_urls(repo: &Repo, name: &str) -> Result<Vec<String>> {
    let out = repo
        .command()
        .args(["remote", "get-url", "--push", "--all", name])
        .output()
        .map_err(Error::Spawn)?;
    if !out.status.success() {
        return Ok(Vec::new());
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_owned)
        .collect())
}

/// How `git merge` joins the branch into HEAD.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeType {
    /// `--ff`: fast-forward when possible, a merge commit otherwise.
    #[default]
    FastForwardIfPossible,
    /// `--no-ff`: always create a merge commit.
    NoFastForward,
    /// `--ff-only`: fail instead of creating a merge commit.
    FastForwardOnly,
    /// `--squash`: stage the combined changes without committing.
    Squash,
}

impl MergeType {
    fn flag(self) -> &'static str {
        match self {
            MergeType::FastForwardIfPossible => "--ff",
            MergeType::NoFastForward => "--no-ff",
            MergeType::FastForwardOnly => "--ff-only",
            MergeType::Squash => "--squash",
        }
    }
}

/// What a [`merge`] did. Conflicts are an outcome, not an error: the merge is
/// left in progress for the conflict editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    /// A merge commit was created.
    Merged,
    FastForwarded,
    /// The changes are staged and nothing is committed (`--squash`).
    Squashed,
    /// There was nothing to merge.
    UpToDate,
    /// This call left a merge in progress (`--squash` leaves none, but its
    /// conflicts still stop it). `conflicts` are the repo-relative conflicted
    /// paths; it is empty when the merge stopped for another reason (`--no-commit`
    /// in `branch.<name>.mergeOptions`, a rejecting `pre-merge-commit` hook) and
    /// only waits for a commit.
    Stopped {
        conflicts: Vec<String>,
    },
}

/// What merging a branch into HEAD would do, computed without touching the
/// work tree or the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergePreview {
    /// HEAD already contains the branch.
    UpToDate,
    /// HEAD is an ancestor of the branch.
    FastForward,
    /// Diverged and mergeable without conflicts; `commits` is the number of
    /// commits only the branch has.
    Clean {
        commits: usize,
    },
    Conflicts {
        commits: usize,
        paths: Vec<String>,
    },
    /// The outcome cannot be predicted; the app words the reason.
    Unavailable(PreviewUnavailable),
}

/// Why a [`MergePreview`] could not be computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewUnavailable {
    /// `git merge-tree --write-tree` needs `need`; the installed git is `have`.
    GitTooOld { have: GitVersion, need: GitVersion },
}

/// The multi-step operation a repository is stopped in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Operation {
    #[default]
    None,
    Merge,
    /// `git merge --squash` staged the changes (`SQUASH_MSG`, no `MERGE_HEAD`)
    /// and waits for a commit.
    Squash,
    /// `progress` is `(current step, total steps)` when git recorded it
    /// (`rebase-merge/msgnum` and `end`); the apply backend has none here.
    Rebase {
        progress: Option<(usize, usize)>,
    },
    CherryPick,
    Revert,
}

/// `git merge-tree --write-tree` needs 2.38; the app's floor is lower, so the
/// conflict preview degrades to [`MergePreview::Unavailable`] instead.
pub(crate) const MERGE_TREE_MIN: GitVersion = GitVersion {
    major: 2,
    minor: 38,
    patch: 0,
};

/// The full ref to merge for the branch shown as `branch`. An unknown branch
/// gives the local ref it would have, so resolving it reports git's own error.
fn merge_ref(repo: &Repo, branch: &str) -> Result<String> {
    Ok(crate::refs::branch_ref(repo, branch)?.unwrap_or_else(|| format!("refs/heads/{branch}")))
}

/// Whether git reads the short name `branch` as `full_ref` and nothing else.
fn names_only(repo: &Repo, branch: &str, full_ref: &str) -> Result<bool> {
    let out = repo
        .command()
        .args([
            "rev-parse",
            "-q",
            "--verify",
            "--symbolic-full-name",
            "--end-of-options",
            branch,
        ])
        .output()
        .map_err(Error::Spawn)?;
    // An ambiguous name prints nothing on stdout.
    Ok(String::from_utf8_lossy(&out.stdout).trim() == full_ref)
}

/// The message git would write for merging the branch `branch` (at `tip`) into
/// HEAD if its short name were unambiguous.
fn default_merge_message(repo: &Repo, branch: &str, full_ref: &str, tip: &str) -> Result<String> {
    let kind = if full_ref.starts_with("refs/remotes/") {
        "remote-tracking branch"
    } else {
        "branch"
    };
    let line = format!("{tip}\t\t{kind} '{branch}' of .\n");
    let mut command = repo.command();
    command.arg("fmt-merge-msg");
    let (out, written) = run_with_stdin(&mut command, line.as_bytes())?;
    let out = check_output(out, "fmt-merge-msg")?;
    written?;
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_owned())
}

/// Merges `branch` into HEAD with `git merge --no-edit`.
///
/// `branch` is always the branch, also when a tag has the same name; the merge
/// message names it the way git does by default.
///
/// A merge this call left stopped is [`MergeOutcome::Stopped`]: a failure with
/// `MERGE_HEAD` (or, for `--squash`, unmerged paths) behind it, or a success
/// that still left `MERGE_HEAD` (`--no-commit` from config). A stop that
/// already existed before the call is not this merge's: git refuses to start
/// and its message is returned as the error. The outcome is told apart by HEAD
/// and the resolved branch tip, not by git's message (the runner forces
/// `LC_ALL=C`, but the text is still not a contract).
pub(crate) fn merge(repo: &Repo, branch: &str, ty: MergeType) -> Result<MergeOutcome> {
    let before = resolve_commit(repo, "HEAD")?;
    let full_ref = merge_ref(repo, branch)?;
    let tip = resolve_commit(repo, &full_ref)?;
    // Every multi-step stop leaves a marker file or dir, so they decide this.
    let was_stopped = operation(repo)? != Operation::None;
    let squash = ty == MergeType::Squash;
    // `--squash` leaves no `MERGE_HEAD`, so its conflicts are told from ones
    // that were already there (a conflicting stash pop) by comparing before/after.
    let old_conflicts = if squash && !was_stopped {
        crate::status::conflicted_paths(repo)?
    } else {
        Vec::new()
    };
    let mut cmd = repo.command();
    cmd.args(["merge", "--no-edit", ty.flag()]);
    if names_only(repo, branch, &full_ref)? {
        cmd.args(["--end-of-options", branch]);
    } else {
        // Git would write the full ref into the message; a squash has none.
        // The message already has the shortlog `merge.log` asks for.
        if !squash {
            let message = default_merge_message(repo, branch, &full_ref, &tip)?;
            cmd.args(["--no-log", "-m", &message]);
        }
        cmd.args(["--end-of-options", &full_ref]);
    }
    let out = cmd.output().map_err(Error::Spawn)?;
    let merge_head = repo.git_dir().join("MERGE_HEAD").exists();
    if !was_stopped && (merge_head || squash) {
        let conflicts = crate::status::conflicted_paths(repo)?;
        if merge_head || (old_conflicts.is_empty() && !conflicts.is_empty()) {
            return Ok(MergeOutcome::Stopped { conflicts });
        }
    }
    if !out.status.success() {
        return Err(failure("merge", out));
    }
    if squash {
        // A squash never moves HEAD, so "up to date" cannot be read from it.
        return Ok(if is_ancestor(repo, &tip, "HEAD")? {
            MergeOutcome::UpToDate
        } else {
            MergeOutcome::Squashed
        });
    }
    let after = resolve_commit(repo, "HEAD")?;
    Ok(if after == before {
        MergeOutcome::UpToDate
    } else if after == tip {
        // HEAD became the branch tip: a fast-forward, even when that tip is
        // itself a merge commit.
        MergeOutcome::FastForwarded
    } else {
        MergeOutcome::Merged
    })
}

/// The commit id `rev` names; a bad ref is an error.
fn resolve_commit(repo: &Repo, rev: &str) -> Result<String> {
    let out = repo
        .command()
        .args(["rev-parse", "--verify", "--end-of-options"])
        .arg(format!("{rev}^{{commit}}"))
        .output()
        .map_err(Error::Spawn)?;
    let out = check_output(out, "rev-parse")?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Predicts `git merge branch` without touching the work tree or the index.
///
/// Ahead/behind counts decide up-to-date and fast-forward; otherwise `git merge-tree
/// --write-tree` merges in memory (it only writes objects). The branch is
/// resolved to a commit id first, so a bad ref is an error rather than a
/// guess, and a name that looks like an option cannot be misread.
pub(crate) fn merge_preview(repo: &Repo, branch: &str) -> Result<MergePreview> {
    let target = resolve_commit(repo, &merge_ref(repo, branch)?)?;

    // `ahead` is what only the branch has, `behind` what only HEAD has.
    let (commits, head_only) = ahead_behind(repo, "HEAD", &target)?;
    if commits == 0 {
        return Ok(MergePreview::UpToDate);
    }
    if head_only == 0 {
        return Ok(MergePreview::FastForward);
    }
    let version = repo.git_version();
    if version < MERGE_TREE_MIN {
        return Ok(MergePreview::Unavailable(PreviewUnavailable::GitTooOld {
            have: version,
            need: MERGE_TREE_MIN,
        }));
    }
    let out = repo
        .command()
        .args(["merge-tree", "--write-tree", "--name-only", "-z", "HEAD"])
        .arg(&target)
        .output()
        .map_err(Error::Spawn)?;
    match out.status.code() {
        Some(0) => Ok(MergePreview::Clean { commits }),
        // Exit 1 is also what a bad ref gives (empty stdout), so conflicts
        // only count when stdout starts with the result tree's hex id.
        Some(1) if starts_with_oid(&out.stdout) => {
            // `<tree>\0<path>\0…\0\0<messages>`: paths end at the empty field.
            let mut paths: Vec<String> = Vec::new();
            for field in out.stdout.split(|b| *b == 0).skip(1) {
                if field.is_empty() {
                    break;
                }
                let path = String::from_utf8_lossy(field).into_owned();
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            Ok(MergePreview::Conflicts { commits, paths })
        }
        _ => Err(failure("merge-tree", out)),
    }
}

fn starts_with_oid(stdout: &[u8]) -> bool {
    let first = stdout.split(|b| *b == 0).next().unwrap_or_default();
    first.len() >= 40 && first.iter().all(u8::is_ascii_hexdigit)
}

/// Abandons the merge or squash in progress. `git merge --abort` needs
/// `MERGE_HEAD`, which a squash never has, so a squash is undone with
/// `git reset --merge` and its `SQUASH_MSG` removed.
pub(crate) fn merge_abort(repo: &Repo) -> Result<()> {
    if operation(repo)? == Operation::Squash {
        run(repo, &["reset", "--merge"], "reset --merge")?;
        return remove_git_file(repo, "SQUASH_MSG");
    }
    run(repo, &["merge", "--abort"], "merge --abort")
}

/// The operation the repository is stopped in, read from the per-worktree git
/// dir. A rebase wins over the others: it replays commits through
/// cherry-pick, so `CHERRY_PICK_HEAD` can exist inside it.
pub(crate) fn operation(repo: &Repo) -> Result<Operation> {
    let dir = repo.git_dir();
    let merge_dir = dir.join("rebase-merge");
    if merge_dir.is_dir() {
        let number = |name: &str| {
            std::fs::read_to_string(merge_dir.join(name))
                .ok()
                .and_then(|text| text.trim().parse::<usize>().ok())
        };
        let progress = number("msgnum").zip(number("end"));
        return Ok(Operation::Rebase { progress });
    }
    if dir.join("rebase-apply").is_dir() {
        return Ok(Operation::Rebase { progress: None });
    }
    Ok(if dir.join("MERGE_HEAD").exists() {
        Operation::Merge
    } else if dir.join("SQUASH_MSG").exists() {
        Operation::Squash
    } else if dir.join("CHERRY_PICK_HEAD").exists() {
        Operation::CherryPick
    } else if dir.join("REVERT_HEAD").exists() {
        Operation::Revert
    } else {
        Operation::None
    })
}

/// The bytes of `name` in the per-worktree git dir; `None` when absent.
fn read_git_file(repo: &Repo, name: &str) -> Result<Option<Vec<u8>>> {
    match std::fs::read(repo.git_dir().join(name)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::Io(err)),
    }
}

/// Removes `name` from the per-worktree git dir; already absent is fine.
fn remove_git_file(repo: &Repo, name: &str) -> Result<()> {
    match std::fs::remove_file(repo.git_dir().join(name)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::Io(err)),
    }
}

/// See [`Repo::merge_heading`].
pub(crate) fn merge_heading(repo: &Repo) -> Result<Option<String>> {
    Ok(read_git_file(repo, "MERGE_MSG")?
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .as_deref()
        .and_then(|text| text.lines().next())
        .and_then(parse_merge_heading))
}

fn parse_merge_heading(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("Merge branch '")
        .or_else(|| line.strip_prefix("Merge remote-tracking branch '"))?;
    let end = rest.find('\'')?;
    let name = &rest[..end];
    (!name.is_empty()).then(|| name.to_string())
}

/// See [`Repo::prepared_message`].
pub(crate) fn prepared_message(repo: &Repo, operation: Operation) -> Result<Option<String>> {
    Ok(merge_info(repo, operation)?.1)
}

/// See [`Repo::merge_info`].
pub(crate) fn merge_info(
    repo: &Repo,
    operation: Operation,
) -> Result<(Option<String>, Option<String>)> {
    // Cherry-pick and revert also leave a `MERGE_MSG`; add them here when the
    // app starts stopping in those operations.
    let name = match operation {
        Operation::Merge => "MERGE_MSG",
        Operation::Squash => "SQUASH_MSG",
        _ => return Ok((None, None)),
    };
    let Some(text) = read_git_file(repo, name)? else {
        return Ok((None, None));
    };
    let heading = (operation == Operation::Merge)
        .then(|| {
            String::from_utf8_lossy(&text)
                .lines()
                .next()
                .and_then(parse_merge_heading)
        })
        .flatten();
    // `git commit -F` keeps comment lines (it does not strip them like the
    // editor flow), and git appends a `# Conflicts:` block; stripspace drops
    // them using the configured `core.commentChar`.
    let mut command = repo.command();
    command.args(["stripspace", "--strip-comments"]);
    let (out, written) = run_with_stdin(&mut command, &text)?;
    let out = check_output(out, "stripspace")?;
    written?;
    let message = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
    Ok((heading, Some(message)))
}

/// Applies one commit on top of HEAD as a new commit.
///
/// A conflict is aborted before it reaches the UI: there is no conflict editor
/// yet, and leaving `CHERRY_PICK_HEAD` behind would make every later operation
/// fail until the user cleaned it up in a terminal.
pub(crate) fn cherry_pick(repo: &Repo, oid: Oid) -> Result<()> {
    pick(repo, "cherry-pick", "CHERRY_PICK_HEAD", &[], oid)
}

/// Reverts one commit with a new commit, aborting a conflicted revert.
pub(crate) fn revert(repo: &Repo, oid: Oid) -> Result<()> {
    pick(repo, "revert", "REVERT_HEAD", &["--no-edit"], oid)
}

/// Runs `git <command> <oid>` and, when it stops, aborts it. `marker` is the
/// ref git sets to `oid` while the command is stopped.
///
/// `--abort` undoes whatever operation is in progress, not only this one, so
/// it must never run over an operation the user had already begun: that would
/// discard their resolved conflicts, or commits of a longer sequence.
fn pick(
    repo: &Repo,
    command: &'static str,
    marker: &str,
    options: &[&str],
    oid: Oid,
) -> Result<()> {
    ensure_can_pick(repo, command)?;
    let oid = oid.to_string();
    let out = repo
        .command()
        .arg(command)
        .args(options)
        .arg(&oid)
        .output()
        .map_err(Error::Spawn)?;
    if out.status.success() {
        return Ok(());
    }
    let error = failure(command, out);
    // Without the marker git refused before starting: nothing to undo.
    if matches!(read_ref(repo, marker), Ok(Some(stopped)) if stopped == oid) {
        let _ = repo.command().args([command, "--abort"]).output();
    }
    Err(error)
}

/// An error when an operation is in progress or paths are unmerged.
fn ensure_can_pick(repo: &Repo, command: &'static str) -> Result<()> {
    let refuse = |reason: &str| {
        Err(Error::Git {
            command,
            code: None,
            stderr: reason.to_owned(),
        })
    };
    // The refs are asked for as well: `operation` looks for files, and a
    // reftable repository keeps these two elsewhere.
    if operation(repo)? != Operation::None
        || read_ref(repo, "CHERRY_PICK_HEAD")?.is_some()
        || read_ref(repo, "REVERT_HEAD")?.is_some()
    {
        return refuse("another operation is in progress; finish or abort it first");
    }
    // Left between two commits of a sequence, e.g. after a conflict in the
    // middle of `cherry-pick A B C` was finished with a plain `git commit`.
    if repo.git_dir().join("sequencer").exists() {
        return refuse(
            "a cherry-pick or revert of several commits is not finished; \
             continue or abort it in a terminal first",
        );
    }
    let out = repo
        .command()
        .args(["ls-files", "--unmerged", "-z"])
        .output()
        .map_err(Error::Spawn)?;
    if !check_output(out, "ls-files --unmerged")?.stdout.is_empty() {
        return refuse("there are unresolved conflicts; resolve them first");
    }
    Ok(())
}

/// The object id `name` holds, or `None` when there is no such ref.
fn read_ref(repo: &Repo, name: &str) -> Result<Option<String>> {
    let out = repo
        .command()
        .args(["rev-parse", "--verify", "--quiet", name])
        .output()
        .map_err(Error::Spawn)?;
    // `--quiet` makes a missing ref a silent exit 1.
    if out.status.code() == Some(1) {
        return Ok(None);
    }
    let out = check_output(out, "rev-parse")?;
    Ok(Some(String::from_utf8_lossy(&out.stdout).trim().to_owned()))
}

pub(crate) fn reset(repo: &Repo, oid: Oid, mode: ResetMode) -> Result<()> {
    let oid = oid.to_string();
    run(repo, &["reset", mode.flag(), &oid], "reset")
}

/// Stashes every change, including untracked files. Returns `false` when no
/// stash was created, so the caller can say so instead of toasting success,
/// and never pops a stash that is not its own.
pub(crate) fn stash_save(repo: &Repo, message: Option<&str>) -> Result<bool> {
    let mut args = vec!["stash", "push", "--include-untracked"];
    if let Some(message) = message {
        args.extend(["-m", message]);
    }
    // Git exits with 0 when it had nothing to stash, and `status` also lists
    // changes a stash cannot hold (a dirty submodule): only the ref tells.
    let before = read_ref(repo, "refs/stash")?;
    if let Err(error) = run(repo, &args, "stash push") {
        // Without a first commit git refuses even when there is nothing to stash.
        let status = crate::status::status(repo)?;
        let clean =
            status.staged.is_empty() && status.unstaged.is_empty() && status.conflicted.is_empty();
        return if clean { Ok(false) } else { Err(error) };
    }
    Ok(read_ref(repo, "refs/stash")? != before)
}

pub(crate) fn stash_apply(repo: &Repo, index: usize) -> Result<()> {
    let reference = format!("stash@{{{index}}}");
    run(repo, &["stash", "apply", &reference], "stash apply")
}

pub(crate) fn stash_pop(repo: &Repo, index: usize) -> Result<()> {
    let reference = format!("stash@{{{index}}}");
    run(repo, &["stash", "pop", &reference], "stash pop")
}

/// Whether `git stash pop --index` failed only because it could not rebuild
/// the index (a conflicting index, or an index with its own changes). Git
/// says so outright and keeps the stash entry; a plain pop can still apply it.
fn index_restore_failed(error: &Error) -> bool {
    let Error::Git { stderr, .. } = error else {
        return false;
    };
    let stderr = stderr.to_lowercase();
    stderr.contains("conflicts in index")
        || stderr.contains("try without --index")
        || stderr.contains("your index contains uncommitted changes")
}

/// Pops a stash and restores which changes were staged. When the index cannot
/// be restored, falls back to a plain pop: the changes come back unstaged but
/// are not lost.
pub(crate) fn stash_pop_keep_index(repo: &Repo, index: usize) -> Result<()> {
    let reference = format!("stash@{{{index}}}");
    let out = repo
        .command()
        .args(["stash", "pop", "--index", &reference])
        .output()
        .map_err(Error::Spawn)?;
    match check_output(out, "stash pop") {
        Ok(_) => Ok(()),
        Err(error) if index_restore_failed(&error) => {
            run(repo, &["stash", "pop", &reference], "stash pop")
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn stash_drop(repo: &Repo, index: usize) -> Result<()> {
    let reference = format!("stash@{{{index}}}");
    run(repo, &["stash", "drop", &reference], "stash drop")
}

/// The user's configured signing key, for the tag dialog's "Sign with" label.
pub(crate) fn signing_key(repo: &Repo) -> Result<Option<String>> {
    let out = repo
        .command()
        .args(["config", "--get", "user.signingkey"])
        .output()
        .map_err(Error::Spawn)?;
    if !out.status.success() {
        return Ok(None);
    }
    let key = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((!key.is_empty()).then_some(key))
}

fn run(repo: &Repo, args: &[&str], command: &'static str) -> Result<()> {
    let out = repo.command().args(args).output().map_err(Error::Spawn)?;
    check_output(out, command).map(drop)
}

fn failure(command: &'static str, out: Output) -> Error {
    Error::Git {
        command,
        code: out.status.code(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// The subjects of the commits in `base..head`, oldest first, at most the 500
/// newest of them. `base` and `head` are any revisions git accepts.
pub(crate) fn commit_subjects(repo: &Repo, base: &str, head: &str) -> Result<Vec<String>> {
    let out = repo
        .command()
        .args(["log", "--reverse", "--max-count=500", "--format=%s"])
        .arg(format!("{base}..{head}"))
        .arg("--")
        .output()
        .map_err(Error::Spawn)?;
    let out = check_output(out, "log")?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect())
}

/// How many commits `head` has that `base` lacks (ahead) and the other way
/// round (behind).
pub(crate) fn ahead_behind(repo: &Repo, base: &str, head: &str) -> Result<(usize, usize)> {
    let out = repo
        .command()
        .args(["rev-list", "--left-right", "--count"])
        .arg(format!("{base}...{head}"))
        .arg("--")
        .output()
        .map_err(Error::Spawn)?;
    let out = check_output(out, "rev-list")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut numbers = text.split_whitespace().map(|n| n.parse::<usize>().ok());
    match (numbers.next().flatten(), numbers.next().flatten()) {
        // `--left-right` prints the commits only in `base` first.
        (Some(behind), Some(ahead)) => Ok((ahead, behind)),
        _ => Err(Error::Parse("rev-list --count")),
    }
}

/// The branch `refs/remotes/<remote>/HEAD` points at (`main` for
/// `origin/main`), or `None` when the remote has no such pointer (a remote
/// that was added, not cloned, never gets one until `git remote set-head`).
pub(crate) fn remote_default_branch(repo: &Repo, remote: &str) -> Result<Option<String>> {
    let out = repo
        .command()
        .args(["symbolic-ref", "--quiet"])
        .arg(format!("refs/remotes/{remote}/HEAD"))
        .output()
        .map_err(Error::Spawn)?;
    // Exit code 1 is "not a symbolic ref" / missing, which is a plain `None`.
    if !out.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .trim()
        .strip_prefix(&format!("refs/remotes/{remote}/"))
        .filter(|branch| !branch.is_empty())
        .map(str::to_owned))
}
