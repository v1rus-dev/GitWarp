<!-- Audit of 2026-12-24 on develop v0.6.1 + the branch-merged fix. Line numbers drift: search by symbol. -->
# Audit: git-core, git-graph and forge

**How it was checked.** Unless marked otherwise, CONFIRMED means I reproduced it against a copy of the real code in a temp dir (git 2.56.1). The repo tree was not edited or built. I did not run the full existing suite. git-graph was audited by reading only, and forge by reading plus one probe.

`gc` = `crates/git-core/src`, `app` = `.../crates/app/src`, `forge` = `.../crates/forge/src`.

## Findings, ranked by impact/effort

### 1. `branch_merged` can wrongly return true, and the dialog then runs `git branch -D` without confirmation (uncommitted code)
CONFIRMED. `gc/branch_log.rs:96-140, 174-233, 258-266`; caller `app/worktree_dialog.rs:465-500`
- **Same-named tag:** `resolve` uses the short name, so a tag `rel` wins over branch `rel`. With an unmerged commit on the branch, `branch_merged("rel","main")` returned `true`. `branch_log` then shows the tag's history, and `merge("rel")` and `merge_preview` report UpToDate.
- **Whitespace:** `patch-id --stable` ignores whitespace. A branch with `  b()` (inside the `if`) counted as squash-merged into a main with ` b()`.
- **Binary files (PLAUSIBLE):** the source of `patch-id` in git 2.31 and 2.38 has no binary handling; 2.39 does. On older git, a binary change may be invisible to the check.
- **Fix:**
  - Resolve `refs/heads/<name>` (and `refs/remotes/<name>`) explicitly, and reuse that in merge and preview.
  - Use `patch-id --verbatim` for the squash check. It exists in 2.39 but not in 2.38. On older git, treat a squash match as unproven, so the dialog asks.
- **Risk:** low; more branches will ask for confirmation. **Size:** S.
- **Tests:** tag and branch with the same name; whitespace-only difference. Both must give `false`.

### 2. A refused cherry-pick or revert destroys the operation already in progress
CONFIRMED. `gc/ops.rs:631-675`; caller `app/ref_dialog.rs:608-613`
- **Scenario:** a conflicted cherry-pick is partly resolved and another cherry-pick or revert is started. Git refuses, then our unconditional `abort` runs. The resolved file went back to its old content and the operation was gone.
- I found no guard in the dialog, but did not trace whether the menu item is disabled in this state.
- **Fix:** return an error if `operation()` is not None or there are unmerged paths, before starting. Abort only an operation this call began.
- **Risk:** low. **Size:** S.
- **Test:** resolve a conflict, call `cherry_pick` and `revert`; expect an error, with file bytes and `CHERRY_PICK_HEAD` unchanged.

### 3. `stash_save` returns true when nothing was stashed, and the app then pops an unrelated stash
CONFIRMED. `gc/ops.rs:677-688`; caller `app/repo_view.rs:866-893`
- **Scenario:** the only change is a dirty submodule. `stash_save` returned `true` but git created no stash. The app's recovery call after a failed checkout, `stash_pop_keep_index(0)`, then applied and dropped the user's old stash.
- **Fix:** compare the `refs/stash` oid before and after. This also replaces the status pre-check (`stash_save` costs 7 processes today).
- **Risk:** low. **Size:** S.
- **Test:** old stash plus dirty submodule; expect `false` and an unchanged stash list.

### 4. Hunk and line staging can write wrong content to the index
CONFIRMED. `gc/status.rs:956-1046, 1075-1097`; `gc/diff.rs:504-602`; caller `app/changes_view.rs:893-930`

Silent corruption:

| Case | Result |
|---|---|
| Latin-1 line `caf\xe9` | index gets `EF BF BD` |
| Partial staging of an untracked CRLF file | CRs are lost |
| Repeated blocks, staging hunk 2 after an unstaged 7-line insertion | line 32 changed instead of 25 |
| 0 context lines, pure insertion | the line lands at the end of the file |

False "patch does not apply" errors: a tracked CRLF file, a diff shown with whitespace ignored, a modification at 0 context, and partly unstaging a hunk with other changes in the middle.

- **Causes:** the patch is rebuilt from lossy text with `\r` stripped; the new-side line number is not corrected for skipped changes; selection rules are not mirrored for reverse apply.
- **Fix, in separate steps:**
  1. Refuse non-UTF-8 content and keep the `\r`.
  2. Recompute the header start. A hand-corrected header landed correctly.
  3. Pass `--unidiff-zero` at 0 context.
  4. In reverse, keep unselected additions as context and drop unselected removals.
  5. Refuse line staging from whitespace-ignoring diffs.
- **Risk:** medium; this is the core write path. **Size:** M–L.
- **Tests:** one per case, asserting exact bytes from `git show :file`. The current partial-unstage test passes only because its unselected line is at end of file.

### 5. Parsed output depends on user config
CONFIRMED, except the `GIT_DIR` part. `gc/git.rs:231-252`
- `i18n.logOutputEncoding=cp1251`: `head_commit` returns garbage, and amending with that text rewrites the commit message as garbage.
- `diff.suppressBlankEmpty=true`: blank context lines vanish (4 of 6 lines parsed), line numbers shift, and staging fails.
- `diff.mnemonicPrefix` and `diff.noprefix` change the parsed path, e.g. to `w/s`.
- PLAUSIBLE: an inherited `GIT_DIR`, `GIT_WORK_TREE` or `GIT_INDEX_FILE` (app launched from a git alias or hook) redirects every command.
- **Fix:** add `-c` overrides for these four keys, and `env_remove` the three variables. Set the scratch `GIT_INDEX_FILE` after the removal.
- **Risk:** low. **Size:** S.
- **Test:** set each key in a test repo and compare results with an unconfigured repo.

### 6. `activity()` can hang forever on a full stderr pipe
CONFIRMED for `activity`; `commits_on_day` by reading. `gc/activity.rs:148`; `gc/log.rs:371-438`
- **Scenario:** stderr is piped but not read while stdout is being read. A malformed `info/grafts` producing 210 KB of warnings hung the call.
- **Fix:** share the stderr drain that `LogStream` already has.
- **Risk:** low. **Size:** S.
- **Test:** the grafts repo, run under a timeout.

### 7. Cancelling a network operation does not return promptly
CONFIRMED. `gc/network.rs:961-996`
- **Scenario:** the loop ends on stderr EOF and joins the reader, but a grandchild (ssh or a hook) keeps the pipe open. Cancel at 0.5 s returned after 8.01 s. A push whose hook left `sleep 6` in the background returned after 6 s.
- **Fix:** poll `try_wait`, allow a short drain after exit, and do not join the reader after a kill.
- **Risk:** medium; the last error lines must not be lost. **Size:** S–M.
- **Test:** a fake ssh that sleeps; cancel must return in under 1 s.

### 8. Network error messages are lost
CONFIRMED. `gc/network.rs:975, 983, 999`
- **Scenario:** any line containing `%` is dropped, so a fetch from a URL with `a%20b` shows only "git exited with an error". Only the first 200 lines are kept, so 300 lines of hook output hide the `rejected` line.
- **Fix:** drop only lines matching the progress format; keep both head and tail.
- **Risk:** low. **Size:** S.
- **Test:** unit tests on both inputs.

### 9. A stalled download ignores cancel and never times out
CONFIRMED. `forge/api/releases.rs:80-160`; caller `app/updater.rs:427`
- **Scenario:** the server sends 3 of 100 bytes and stops. The download had still not returned 20 s after cancel. `timeout_global` is `None`, and cancel is checked only between blocking reads.
- **Fix:** add connect and response timeouts plus a stall limit. If ureq's body timeout covers the whole body rather than idle time, read on a helper thread and use `recv_timeout`.
- **Risk:** low to medium; slow but live downloads must survive. **Size:** S–M.
- **Test:** that stalled local server; cancel returns within about 1 s.

### 10. The SSH host key the user approves is not necessarily the one saved
CONFIRMED by reading; the ed25519 part was run. `gc/ssh.rs:104, 145, 634-671`; `app/network_ops.rs:327-388`
- `trust_host_key` scans again after the user has approved the displayed fingerprint, so a changed answer is saved unseen.
- The ed25519 preference compares with `"ed25519"` while the value is `"ssh-ed25519"`, so an earlier RSA line wins.
- The app's session cache checks `host` but inserts `host_argument`. Non-default ports never hit the cache, and a trusted `host:22` skips the check for another port on the same host.
- `trusted_hosts_in` runs one `ssh-keygen` per line: 300 hosts took 1.2 s.
- **Fix:** pass the approved keys into `trust_host_key`; fix the comparison; use `host_argument` for both.
- **Risk:** low; one API signature changes. **Size:** S–M.
- **Test:** a scanner stub returning different keys on the second call; an RSA-then-ed25519 file.

### 11. `head()` returns `heads/rel` when a tag shares the branch name
CONFIRMED. `gc/refs.rs:177`
- **Scenario:** `symbolic-ref --short` disambiguates the name, but the UI compares it with `rel`, so the current branch is not recognised.
- **Fix:** read the full ref and strip `refs/heads/`.
- **Risk:** low. **Size:** XS.
- **Test:** branch and tag with the same name.

### 12. Worktree listing needs git 2.36, but the declared minimum is 2.31
CONFIRMED from git sources; not run on an old git. `gc/worktree.rs:28`; `GitVersion::MIN` in `gc/git.rs`
- **Scenario:** `worktree list -z` is absent in the 2.35 source and announced in the 2.36 release notes. On 2.31–2.35 `worktrees()` should fail; the sidebar logs list failures and shows an empty list.
- **Fix:** below 2.36, run without `-z` and split on newlines. Alternatively raise the minimum, which is a product decision.
- **Risk:** low. **Size:** S.
- **Test:** a parser test on newline output, plus version-gated arguments.

### 13. Stage-all fails on very large change sets
CONFIRMED on Linux. `gc/status.rs:433, 522, 578`; caller `app/changes_view.rs:985-1015`
- **Scenario:** all paths go into argv. 20k paths worked; 60k gave `Argument list too long`. Windows' limit of about 32K characters would hit at some hundreds of files (not run).
- **Fix:** `--pathspec-from-file=- --pathspec-file-nul` for commands that support it; chunk `clean`. Keep literal pathspecs.
- **Risk:** low. **Size:** S.
- **Test:** 60k paths on Linux, or a unit test that paths are absent from argv.

### 14. Quadratic work and extra processes on hot paths
CONFIRMED.
- **`parse_patch`** (`gc/diff.rs:563-584`) recounts line numbers for each line: 5k lines 40 ms, 10k 127 ms, 19.9k 505 ms (release). Fix: running counters.
- **`status`** (`gc/status.rs:217`) does a linear `any` per untracked file: 5k 93 ms, 10k 247 ms, 20k 0.8–1.7 s, against 45 ms for `git status`. Part of that is reading files; I did not separate the two. Fix: a `HashSet`.
- **Processes:** `--raw --numstat -z` gives both data sets in one run, checked for root commits and first-parent merges.

| Call | Now | Possible |
|---|---|---|
| `working_status` | 6 | 4 |
| `commit_changes` | 3 | 1 |
| `file_diff` | 2 | 1 |

- **Risk:** low for the counters and set; medium for the combined parser. **Size:** S + M; land them separately.
- **Tests:** existing diff tests, a line-number test with mixed hunks, and old-versus-new comparison on renames, binaries, root and merge commits.

## Below the cut
- **Tags** (`gc/ops.rs:166-216`), CONFIRMED: `tag.gpgSign=true` breaks lightweight creation. `rename_tag` drops `#` lines and copies the old signature text into the new message.
- **Submodules**, CONFIRMED: one gitlink without a `.gitmodules` entry makes the whole `submodules()` list fail.
- **Discard**, CONFIRMED: discarding an untracked nested repo returns Ok but removes nothing.
- **`credential::fill`**, CONFIRMED: runs `SSH_ASKPASS`, so it can open a dialog.
- **`head_commit`** (`gc/status.rs:249`), by reading: turns any git failure into `Ok(None)`.
- **Squash check**, by reading: buffers the whole `log -p`. That is 12.8 MB for up to 1000 commits of this repo, so not urgent.
- **Cleanups:** the "HEAD exists" check is duplicated 4 times, rev-parse resolving 4, `is_ancestor` 3 and stdin-piping children 6.
- **Possibly dead API:** `reject`, `approve`, `short_oid` and `with_engine` have no app/ui callers. Check tests and internal use before removing.

## Already sound
- **Read-only commands:** status and worktree diffs disable optional locks and use a scratch index.
- **Paths:** literal pathspecs, and `-z` parsing of names.
- **Processes:** `LogStream` and `CommitCount` drain stderr and kill the child; `patch_ids` and stripspace write from a thread; the `git --version` probe has a timeout.
- **Merge and conflict code:** merge outcome detection and preview (apart from name resolution in #1), conflict guards, path safety, blob caps and UTF-8 refusal.
- **Other git-core:** `Oid` parsing, repo scanning, stash-index parsing under `log.date`, and binary squash detection on current git.
- **forge:** tokens stay out of Debug output and errors, authenticated requests follow no redirects, paging is same-origin, the ETag cache is keyed by credentials, API calls have a 15 s timeout, and downloads are https-only.
- **git-graph:** layout and collapse are linear in lanes; I found no defects.
