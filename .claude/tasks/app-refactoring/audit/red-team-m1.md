<!-- Accepted in full. Binding for M1: where it differs from the audits, this file wins. -->
red-team — 10 gaps

"Reproduced" means I ran real git 2.56.1 in throwaway repositories. Nothing was built and no repo file was changed. `gc` = `crates/git-core/src`, `app` = `crates/app/src`.

**1. M1.S3: the planned guard still lets `abort` delete the user's commits (reproduced)**
- I'd have to guess what "operation in progress" covers, because the plan (G2) doesn't mention `sequencer/`. `operation()` (`gc/ops.rs:513-539`) never looks at it.
- Case: `cherry-pick A B C` stops on B, and the user resolves it with a plain `git commit`. `CHERRY_PICK_HEAD` is gone, nothing is unmerged and `operation()` is `None`, but `.git/sequencer` remains.
- A new pick then conflicts. Our `abort` (`ops.rs:662`) rewound HEAD to before the whole sequence, dropping two finished commits.
- **Plan G2, replace the text with:** "Refuse before starting when `operation()` is not None, `<git_dir>/sequencer` exists, or paths are unmerged. Do not add a new `Operation` variant."
- **S3 acceptance, add:** "also with only `.git/sequencer` left: `cherry_pick` and `revert` return an error and HEAD is unchanged."

**2. M1.S2: `--verbatim` on the squash check alone leaves the false "merged" (reproduced)**
- `rebase_merged` runs before `squash_merged` and uses `git cherry` (`gc/branch_log.rs:158-171`), which also ignores whitespace.
- A one-commit branch adding `  b()`, against a main with ` b()`, gave `- <oid>`. So `branch_merged` returns true and the dialog runs `-D`. The step's own acceptance fails if the test uses one commit. With two commits it can pass while the bug remains.
- `git cherry` also skips merge commits, so content that exists only in a merge resolution is not checked (by reading).
- **Plan G1, replace the squash sentence with:** "Both the rebase and the squash check compare `patch-id --verbatim` ids; do not use `git cherry`. Rebase: every commit in `base..tip` has its id on the target, and a range containing merge commits is unproven. Below git 2.39 both checks return `false`."
- **S2 acceptance, add:** "whitespace case tested with a one-commit and a two-commit branch; the old-git path tested with a unix-only wrapper script passed as `GitChoice::Custom` that reports 2.38 and otherwise execs git."

**3. M1.S4: keeping `\r` for untracked files breaks `core.autocrlf=true` (reproduced)**
- `untracked_diff` reads raw work-tree bytes (`gc/status.rs:674-745`), and `git apply --cached` does not convert line endings.
- With `autocrlf=true`, the Git for Windows default, a kept `\r` put `a\r\n` in the index, while `git add` stores `a\n`. Today's stripping happens to be right there, so the step would corrupt Windows users' index.
- `TempRepo` forces `autocrlf=false` (`app/test_support.rs`), so no app test would notice.
- A scratch index with `git add -N` followed by `git diff` produced correctly converted lines.
- **S4 acceptance, replace the first clause with:** "Partial staging stores the same bytes `git add` would store for those lines: CRLF kept with `core.autocrlf=false`, LF with `core.autocrlf=true` or `.gitattributes text=auto`; tested for tracked and untracked files. Build the untracked patch from git's converted content (scratch index + `add -N` + `diff`), not from raw file bytes."

**4. M1.S8: the "ed25519 comparison" is also inverted, so the described fix causes a new bug**
- `gc/ssh.rs:670-674`: `Some(existing) if !existing.kind.eq("ed25519") => {}` keeps a non-ed25519 entry and replaces an ed25519 one.
- Correcting only the string to `ssh-ed25519` still keeps an earlier RSA line, and now lets a later RSA line replace ed25519. The acceptance covers only one order.
- **Plan G10, replace "fix the ed25519 preference" with:** "replace the stored entry only when the new line is `ssh-ed25519` and the stored one is not."
- **S8 acceptance, change to:** "ed25519 is shown for both RSA-then-ed25519 and ed25519-then-RSA files."

**5. M1.S8: the approved-key API is undefined, and `replace_host_key` can lose the "changed" warning**
- `HostKey` holds only a fingerprint and kind (`ssh.rs:27`), not the `known_hosts` line, so I'd have to guess how approved keys reach the write.
- `replace_host_key` (`ssh.rs:184-196`) runs `ssh-keygen -R` first and then calls `trust_host_key`. If saving now fails because the keys differ, the old key is already gone. The next connection shows a plain "unknown host" prompt instead of "changed".
- `scan_host` hardcodes `ssh-keyscan` (`ssh.rs:819`), so there is no place for the scanner stub the acceptance needs.
- **Plan G10, add:** "`HostKey` gains the raw scanned line. `trust_host_key(target, &keys)` and `replace_host_key(target, &keys)` write exactly those lines without rescanning; both callers are in `network_ops.rs:364,381`. Replace validates that `keys` is non-empty before removing the old entry. Use inner functions that take the known_hosts path and a scanner closure; tests call those and never set process env."
- **S8 acceptance, add:** "a failed replace leaves the old entry in place."

**6. M1.S5: header recomputation is not specified for unstaging, and the likely fix corrupts the index (reproduced)**
- `git apply --reverse` positions a hunk by the patch's **old** start. I unstaged only hunk 2 (`-29 +36`) in a file with repeated blocks. The change landed on line 32 instead of 39.
- The forward rule (new = old + picked delta, `-29 +29`) gave the same wrong result. `-36 +36` was correct. The acceptance lists the repeated-block case only for staging.
- An existing unit test pins `@@ -1,0 +1,1 @@` for an added file (`gc/status.rs:1223`). A general recompute that shifts zero-count starts by one breaks it, and AC-7 forbids weakening tests.
- **Plan G4, replace "recompute header starts for skipped changes" with:** "Stage: `new_start = old_start + net lines of earlier picked hunks`. Unstage: keep `new_start`, set `old_start = new_start − net lines of earlier picked hunks`. Adjust by one when a side has 0 lines. Patches for `ChangeKind::Added` keep the diff's own starts."
- **S5 acceptance, add:** "exact index bytes when unstaging only hunk 2 of a file with repeated blocks after a still-staged insertion."

**7. M1.S2: merging by full ref changes commit messages and breaks existing tests (reproduced)**
- `git merge refs/heads/rel` writes `Merge branch 'refs/heads/rel'`; remote refs behave the same way. Passing an oid gives a "commit" message instead.
- `parse_merge_heading` (`ops.rs:568`) and `branch_in_subject` (`branch_log.rs:395`) then show the full ref name in the UI.
- Existing assertions of `Merge branch 'side'` fail: `git-core/tests/merge_ops.rs:373,378` and `app/changes_view.rs:3718`.
- **Plan G1, add:** "Resolve to the full ref but keep git's default message for the short name. Pass `-m` with the output of `git fmt-merge-msg` fed `<oid>\t\tbranch '<name>' of .` (or `remote-tracking branch '<remote/name>'`). Squash merges get no `-m`. Use the full ref also in `first_parent_log` and the squash `is_ancestor`."
- **S2 acceptance, add:** "the merge subject is unchanged for local and remote branches."
- I confirmed the `fmt-merge-msg` output and a merge using it for a local branch only. Check the ` into <branch>` suffix and the conflict case during the step.

**8. M1.S4 and M1.S5: `FileDiff` cannot carry what the staging code must check**
- `stage_selection(file, diff, picks)` receives already-lossy text. It has no flag for invalid UTF-8, for CR, or for the `DiffOptions` used (`gc/status.rs:597-615`, `gc/diff.rs:504-600`). I'd have to invent all three.
- The obvious shortcut, leaving `\r` in `DiffLine.text`, puts it into every rendered diff row, which goes against AC-7.
- `worktree_file` also feeds the conflict view. Its marker check needs an empty rest or a space (`app/changes_view.rs:2867`), so `=======\r` would no longer be recognised.
- **S4 notes, add:** "Do not put `\r` into `DiffLine.text` and do not change `worktree_file`. Add `DiffLine.cr: bool`, and on `FileDiff` add `lossy: bool` (set from `from_utf8` failure, not from the presence of U+FFFD) and `whitespace: DiffWhitespace`. `build_patch` re-adds `\r`."
- **S5 acceptance, make explicit:** "line picks are refused when `diff.whitespace != None`; whole-hunk picks keep today's behaviour."

**9. M1.S7: the "existing new-folder thread" does not run where it is needed**
- It is enabled only on Linux in `Mode::Normal` (`app/repo_watch.rs:510`), and it exits when there is no work-tree root (`:564`). Reduced mode and bare repositories would stay broken.
- macOS and Windows have the same gap for a linked worktree, whose common dir lies outside the watched root.
- Git deletes `.git/worktrees` when the last linked worktree is removed (reproduced), so a "missing at start" list misses its recreation.
- A new `modules/<name>` is not a planned path at start either.
- **Plan S11, replace with:** "Run the thread on all platforms and in both modes, without requiring a root; only the work-tree folder part stays Linux + Normal. On every create, rename or remove event inside the git or common dir, recompute `watch_plan` in Reduced mode, watch entries not currently watched, drop vanished ones from the watched set, and emit the kind of each newly watched folder."
- **S7 acceptance, add:** "the same in Reduced mode; and after the last worktree is removed and `worktrees/` is recreated."

**10. M1.S1 and M1.S6: two acceptance tests are unreliable as worded**
- S1: plain `git status` may refresh and rewrite `.git/index`. That is a real change, so it correctly signals INDEX and the "no signal" test can fail at random. The app itself reads with `GIT_OPTIONAL_LOCKS=0` (`gc/lib.rs:229`). The `started` helper also creates only an empty commit (`repo_watch.rs:1293`), so there is no tracked file to read.
- S6: proving "inherited `GIT_DIR` does not redirect" by setting process env would redirect the raw `git` calls of parallel tests in the same binary.
- **S1 acceptance, change to:** "with a committed file, no signal for 2 s after `GIT_OPTIONAL_LOCKS=0 git status` and `git for-each-ref`, once start-up signals are drained; on the old code the same test sees a signal."
- **S6 acceptance, add:** "check the three variables through `Command::get_envs()` on `Git::command()`, or in a re-executed child test process; never with `std::env::set_var`. A scratch-index command still carries its `GIT_INDEX_FILE`."

**Checked, no gap**
- **Ignoring `Access` events:** safe. In notify 8.2.2, writes, creates, deletes, renames and attribute changes arrive as other kinds, and a `lock -> name` rename keeps the final path. The watcher never subscribes to `CLOSE_NOWRITE`. An overflow arrives as `Other` with the rescan flag, so `need_rescan` must stay outside the kind filter.
- **Env removal in `Git::command()`:** does not conflict with the scratch index. `ScratchIndex::apply` is the only place in `crates/` that sets `GIT_INDEX_FILE`, and it runs after the command is built.
- **`stash_save` oid comparison:** compatible with the existing stash tests, including the one that expects git's error when there are only conflicts.
