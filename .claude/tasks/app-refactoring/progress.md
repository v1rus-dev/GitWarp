# Progress — app-refactoring

## M1 — Data safety and the idle watcher loop

### M1.S1 — Stop the watcher reacting to git's own reads
- `crates/app/src/repo_watch.rs`: `signal_of` skips `Access` events except `Close(Write)`; the rescan check stays before the filter.
- Tests: `reads_by_git_do_not_signal` (real watcher, Linux) and `signal_ignores_reads_but_not_writes_or_rescans`; both failed before the fix.
- Verified: `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`, `cargo test -p app` (993 passed, 1 ignored).
- Not verified: watcher behaviour on macOS and Windows; the app was not run (no visible change).

### M1.S2 — Make the merged-branch check safe
- `refs.rs`: `branch_ref` gives the full ref of a branch (local, then remote). `branch_log`, `branch_merged` (local only), `merge` and `merge_preview` use it, so a same-named tag no longer wins.
- `branch_log.rs`: rebase and squash checks compare `patch-id --verbatim` ids; `git cherry` is gone. Merge or empty commits in the range make a rebase unproven; below git 2.39 both checks are false. The patches also show submodule changes hidden by the user's config.
- `ops.rs`: when the short name is ambiguous, the full ref is merged with the message from `git fmt-merge-msg`; otherwise the git call is as before.
- Tests: 8 in `tests/branch_calls.rs`, 5 in `tests/merge_ops.rs`. With the old sources restored all 13 failed.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (338 passed), `cargo test -p app` (993 passed, 1 ignored), git 2.56.1.
- Not verified: a real git older than 2.39 (only a wrapper reporting 2.38, unix); the app was not run (no visible change).

### M1.S3 — Protect an operation in progress and unrelated stashes
- `ops.rs`: `cherry_pick` and `revert` share `pick`. It refuses before starting git when an operation is in progress, `<git_dir>/sequencer` exists or paths are unmerged, and runs `--abort` only when `CHERRY_PICK_HEAD`/`REVERT_HEAD` names the commit this call asked for.
- `ops.rs`: `stash_save` returns true only when `refs/stash` changed. The app's `stash_then_checkout` and the dialogs needed no change: they already act on the `false` and show the error.
- Tests: 5 in `tests/ref_ops.rs`. With the old `ops.rs` restored, the three regression tests failed (operation in progress, only `sequencer` left, dirty submodule); the other two (own conflict is aborted, clean repository without commits) guard existing behaviour.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (343 passed), `cargo test -p app` (993 passed, 1 ignored).
- Not verified: a reftable repository; the app was not run (only the error text in an existing dialog is new).

### M1.S4 — Stage exact bytes
- `diff.rs`: `DiffLine.cr` keeps a trailing `\r` out of the text; `FileDiff` gains `lossy` (hunk content is not UTF-8), `whitespace` (for M1.S5) and `new_file_mode`. Lines are decoded one by one, so a section name git cut inside a character does not count as lossy. Line numbers are now counted incrementally (was quadratic).
- `status.rs`: `untracked_diff` shows what `git add` would store (scratch index, `add --intent-to-add`, `diff`); the real index is never used. If git cannot give text, the raw file is shown and marked `lossy`. `build_patch` restores `\r`; staging or unstaging a part of a `lossy` diff returns the new `Error::InexactDiff`.
- `changes_view.rs` needed no change: it already shows the error text.
- Done beyond the plan: a partly staged new file keeps its mode (executable, symlink).
- Tests: 10 in `tests/partial_staging.rs`, 2 in `diff.rs`. On the old sources (with the new names stubbed) 6 of the 10 failed: tracked CRLF, line-ending-only change, untracked CRLF, non-UTF-8, binary filter, file mode. The other four (autocrlf, `text=auto`, clean git dir, 30,000-line file) passed there and guard existing behaviour. The 2 in `diff.rs` test new fields and were not run on the old code.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (355 passed), `cargo test -p app` (993 passed, 1 ignored), `cargo build -p app`, git 2.56.1.
- Not verified: Windows and macOS; a real LFS or git-crypt filter; the app was not run, so the refusal message and the CRLF view were not checked on screen.

### M1.S5 — Build correct partial patches
- `status.rs`: `build_patch` knows the direction. When unstaging, unpicked additions stay as context and unpicked removals are dropped. The start on the index side is kept, the other one is that start plus or minus the net lines of the picked hunks above. `Added` patches keep the diff's own starts.
- `FileDiff.zero_context` makes `git apply` run with `--unidiff-zero`. Line picks from a diff that ignores whitespace return the new `Error::WhitespaceIgnored`; whole hunks are still accepted.
- Deviation from the plan: an empty result side is not shifted by one. Git searches for the hunk at that number, and one line too low it took an equal line above a last line without a newline (found by a random comparison, now a test).
- Done beyond the plan: a line without a newline that is no longer last gets one; git joined it with the next line.
- Tests: 8 in `tests/partial_staging.rs`. With the old `status.rs` 7 failed; the eighth (equal line above) passes there and fails with the plan's shift by one.
- Also checked: a temporary test (not kept) compared up to 6,000 random selections, both directions, 0, 1 and 3 context lines, with a byte model: no difference.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (363 passed), `cargo test -p app` (993 passed, 1 ignored), `cargo build -p app`, git 2.56.1.
- Not verified: Windows and macOS; the app was not run, so the new refusal message was not checked on screen.

### M1.S6 — Isolate git output from user config and environment
- `git.rs`: `Git::command()` removes `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE` and overrides `i18n.logOutputEncoding`, `diff.suppressBlankEmpty`, `diff.mnemonicPrefix`, `diff.noprefix`, `diff.srcPrefix`, `diff.dstPrefix`.
- `refs.rs`, `ops.rs`: `head()`, the upstream name in `refs()` and `remote_default_branch` read full ref names, so a same-named tag no longer changes them.
- Done beyond the plan: the two prefix keys of git 2.45+, the upstream name and `remote_default_branch`.
- Tests: 3 in `tests/user_config.rs`, 1 in `git.rs`, 1 in `status.rs`. On the old sources the first 4 failed; the scratch-index one passes there and guards the order of removal and set.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (all passed), `cargo test -p app` (993 passed, 1 ignored), git 2.56.1.
- Not verified: Windows and macOS; a git older than 2.45; the app was not run (no visible change).

### M1.S7 — Watch git folders created after start
- `repo_watch.rs`: the helper thread now runs on every platform and in both modes. After a batch that creates, removes or renames something in the git or common dir it re-reads the Reduced plan, drops watches on folders that are gone or were replaced, adds the missing ones and reports their kinds (`logs/refs` as STASH).
- Tests: 5 real-watcher tests (Linux): second worktree and recreated `worktrees/`, each in Normal and Reduced mode, and a remove-and-add within one debounce delay. All 5 failed before the fix.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p app` (998 passed, 1 ignored), `cargo build -p app`.
- Not verified: macOS and Windows (on Windows also that a watch does not block git from recreating `worktrees/`); late `modules/` and `logs/refs` have no test of their own; the app was not run (no visible change).

### M1.S8 — Save exactly the approved SSH host key
- `ssh.rs`: `HostKey.line` carries the scanned line; `trust_host_key(target, &keys)` and `replace_host_key(target, &keys)` write exactly those lines and never scan. Replace checks the keys first and swaps the finished file in, so a failure leaves the old entry. The trusted-host list prefers `ssh-ed25519` in any file order.
- `network_ops.rs`: the session cache reads and writes by `host_argument`, so each port is checked on its own and port 2222 is no longer scanned again on every job.
- Done beyond the plan: a missing final newline in `known_hosts` no longer glues the new key to the last entry.
- Tests: 4 in `ssh.rs`, 1 in `network_ops.rs`, all on temporary files with a fake scanner. With the old logic put back, the ed25519, failed-replace, final-newline and port tests failed. The second scan itself could not be run on the old code (it called `ssh-keyscan` directly); the tests assert one scan and the exact file content.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (372 passed), `cargo test -p app` (999 passed, 1 ignored), `cargo build -p app`, OpenSSH 10.6.
- Not verified: Windows and macOS; a real SSH server; the app was not run, so the host-key dialog was not checked on screen (its code is unchanged).

### M1.S9 — Stage parts of a deleted file
- `status.rs`: `build_patch` writes a deletion only when no line is left; otherwise it writes a modification, so the entry keeps its mode. `diff.rs`: `FileDiff.deleted_file_mode` carries the mode from git's diff header; `100644` is only the fallback.
- Done beyond the plan: unstaging some lines of a staged new file always failed the same way ("new file depends on old contents"). It is now a modification too.
- Tests: 4 in `tests/partial_staging.rs`; the symlink and executable round trip is unix only. On the old sources 3 failed; the fourth (every line removes the entry) passes there and guards the kept behaviour.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (376 passed), `cargo test -p app` (999 passed, 1 ignored), `cargo build -p app`, git 2.56.1.
- Not verified: Windows and macOS; a git older than 2.56; the app was not run, so the action was not tried on screen.

### M1.S10 — Isolate the watcher's check-ignore call
- `repo_watch.rs`: `ignored_among` builds its command through `check_ignore_command`, which removes `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE`.
- Test: `check_ignore_drops_an_inherited_repository_location` (the removal did not exist before, so it cannot pass on the old code; not run there).
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p app` (1000 passed, 1 ignored; includes the real-git ignored-folder tests).
- Not verified: Windows and macOS; the app was not run (no visible change).

### M1.S11 — Drop the old SSH host key from a damaged known_hosts
- `ssh.rs`: when `ssh-keygen -R` refuses the file, `drop_stored_keys` removes the lines `ssh-keygen -F` reports for the host, except `CA` and `REVOKED` ones, and searches again. If the search fails or a line is still found, an error is returned and `known_hosts` is unchanged. The previous content goes to `known_hosts.old`. A valid file still takes the `-R` path.
- `replace_host_key_in` takes the search as an argument, so a test can make it fail; the three existing test calls pass the real one, their assertions are unchanged.
- Tests: 4 in `ssh.rs`, on temporary files only. With the fallback switched off 2 failed (malformed file, old key that cannot be removed); the other two (host not in a malformed file, parser) guard kept behaviour and new code.
- Verified: fmt, clippy `-D warnings` on the workspace, `cargo test -p git-core` (380 passed), `cargo test -p app` (1000 passed, 1 ignored), `cargo build -p app`, OpenSSH 10.6.
- Not verified: Windows and macOS; an older OpenSSH; the app was not run (no visible change).

### Replan of M1 after its red check
- Cause: the linker had no space left in `/tmp`; no code of the mission is involved. `env.sh` now points `TMPDIR` to a folder on disk.
- Verified: the unchanged M1 check passes with that `TMPDIR`: fmt, clippy, both builds, `cargo test --workspace` including the 4 `ui` doctests.
- Left for the developer: `/tmp` is about 98% full with files of other projects; nothing there was deleted. `/var/tmp/gitwarp-mission` can be removed after the mission.

### M1 close — review
- Fixed in review: push, pull, the pull request dialog and remote branch delete use full refs; a text-converted diff refuses partial staging; `diff.submodule` is overridden; Forget removes hashed and multi-name rows; SSH hosts starting with `-` are refused. Details in `finalize-M1.md`.
- Verified: full M1 check green; the new tests failed without their fixes. The `forget_host` lock test can only pass falsely on a slow machine.
- Not verified: Windows and macOS; the app was not run.

## M2 — git-core and forge reliability and speed

### M2.S1 — Run child processes without pipe deadlocks
- New `child.rs`: `drain_stderr` and `run_with_stdin` (stdin written from a thread). Used by `activity`, `commits_on_day`, `LogStream`, `CommitCount`, `read_blobs`, `commit`, `apply_patch`, `credential`, `patch_ids`, `stripspace`, `fmt-merge-msg`, `hash-object`, `update-index --index-info`. A failed git now reports its own message; a write error counts only after success.
- Tests: 4 in `tests/child_pipes.rs` (unix, fake git). Per the implementer, all 4 failed on the old code (3 hung, 1 returned a broken pipe).
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test -p git-core`, `-p app` (1001 passed, 1 ignored), `-p ui`, `cargo test`.
- Not verified: Windows and macOS; `LogStream`, `CommitCount` and `read_blobs` have no flood test of their own; the app was not run (no visible change).

### M2.S2 — Return promptly from cancelled and finished network calls
- `network.rs`: the end of git ends the job, not the end of its pipes. Cancel kills git and returns at once; after a normal exit a drain runs until the pipes close, 500 ms pass without output, or 3 s in total. One `Collector` handles a line in the loop and in the drain, so a late ref line sets `changed`. A cancelled or failed `clone` retries removing its folder for up to 3 s.
- Tests: 6 in `tests/network_prompt_return.rs` (unix, fake ssh, hooks and git), 3 unit tests. Per the implementer, 5 of the 6 fail on the old `network.rs` after about 30 s each. The sixth (a hook's background job is not killed by a closed pipe) guards the new code and failed when that rule was removed.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test -p git-core`, `-p app`, `-p ui`, `cargo test`. Afterwards one unit test was made independent of timing; fmt, git-core clippy and the git-core unit tests were run again.
- Not verified: Windows and macOS; a real SSH server; the app was not run (no visible change).

### M2.S3 — Keep network error messages
- `network.rs`: one matcher (`<text>: <n>% (<a>/<b>)`, optional `remote: `) decides what is progress, for the stored text and for `percent`. Every other line is kept: the first 100 and the last 100, with a `[... N lines omitted ...]` mark between; `changed` sees every line.
- Tests: 5 unit tests and `tests/network_messages.rs` (a real failed fetch from a URL with `a%20b`). Per the implementer, all but the "200 lines are kept whole" guard failed on the old code.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p git-core`, `-p ui`, `-p app` — all passed.
- Not verified: Windows and macOS; the app was not run (the only visible change is which lines of git's own output appear).

### M2.S4 — Stop stalled downloads
- `forge/src/api/releases.rs`: the request, redirects and body reads run on a helper thread; the caller polls `cancel` every 100 ms. Stall limit 30 s through ureq `timeout_per_read`. File work, progress and rename stay on the caller's thread.
- Tests: 4 in `api/tests.rs` (raw local server). Per the implementer, the 3 stall and cancel tests failed on the old body (no return within 10 s); the slow-but-steady one guards against a whole-body limit.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p forge`, `-p ui`, `-p app` — all passed.
- Not verified: Windows and macOS; a real GitHub download; the app was not run (no visible change).

### M2.S5 — List worktrees with git 2.31 to 2.35
- `worktree.rs`: `-z` is passed from git 2.36 on; below it the newline output is parsed and a C-quoted lock reason is unquoted. `GitVersion::MIN` is unchanged.
- Tests: 2 in `tests/worktree_versions.rs` (unix, wrapper reporting 2.35.0 and 2.36.0), 2 parser tests. The 2.35 test failed on the old code; the 2.36 one passed there and guards the kept `-z`. The existing parser tests only got the new separator argument.
- Verified: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p git-core`, `-p app` (1001 passed, 1 ignored), `-p ui`, git 2.56.1.
- Not verified: Windows and macOS; a real git older than 2.36 (there a worktree path holding a line break cannot be read, as git does not quote it); the app was not run (no visible change).

### M2.S6 — Stage, unstage and discard any number of paths
- `status.rs`: `add`, `restore` and `rm --cached` read their paths from stdin (`--pathspec-from-file=- --pathspec-file-nul`, still literal). `git clean` has no such option, so its paths are split into runs of at most 24,000 bytes; a failed run does not stop the next ones. A path that still exists after a successful `clean` is reported as the new `Error::NotRemoved`, which names it.
- Tests: 7 in `tests/many_paths.rs`, 1 unit test for the splitting. On the old code the 2 tests with 12,000 paths failed ("Argument list too long") and so did the 2 nested-repository ones (`Ok` returned); the other 3 (literal names, empty lists, dangling link) passed there and guard existing behaviour.
- Verified: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, tests of `git-core` (421), `app` (1001 passed, 1 ignored), `ui`, `forge`, `git-graph`, git 2.56.1.
- Not verified: Windows and macOS, so the Windows command-line limit is only covered by the size of the runs; a real git 2.31; the app was not run (the only visible change is the new error text).

### M2.S7 — Read the working status with fewer processes
- `status.rs`: each side is one `git diff --raw --numstat -z`, so `status()` starts 4 processes (3 on an unborn branch, where `log` is skipped). Untracked paths are matched through a set. `head_commit` returns `None` only when `HEAD` does not resolve, otherwise git's error.
- `diff.rs`: new `parse_raw_numstat` (for M2.S8 too). The "HEAD exists" check is one helper, `refs::has_head`.
- Tests: `tests/working_status.rs` (10), 2 parser tests, 1 porcelain test. Per the implementer, 3 failed on the old code (the two process counts and the unreadable `HEAD` commit); the content tests passed before and after.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p git-core` (434), `-p ui`, `-p app` (1001), git 2.56.1.
- Not verified: Windows and macOS; the app was not run (no visible change in a readable repository).

### M2.S8 — Read a commit's files and diffs in one process
- `diff.rs`: `commit_changes` and `file_diff_with` each run one `diff-tree --root --diff-merges=first-parent`; the dead `diff_tree`, `parse_name_status` and `NamedFile` are removed.
- Tests: `tests/commit_diffs.rs` (8). Per the implementer, only the 2 process-count tests failed on the old code (3 and 2 processes); the content tests passed before and after.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p git-core` (441), `-p ui`, `-p app` (1001 passed, 1 ignored), git 2.56.1.
- Not verified: Windows and macOS, git 2.31; the app was not run (no visible change).

### M2.S9 — Create and rename tags correctly
- `ops.rs`: lightweight tags use `--no-sign`; `rename_tag` passes the message as bytes through stdin with `--cleanup=verbatim`, without the old signature.
- Tests: 3 new in `tests/ref_ops.rs` (lightweight with `tag.gpgSign=true`, exact annotated message, SSH-signed tag with a throwaway key); all 3 failed on the old code.
- Verified: fmt, clippy `-D warnings`, `cargo test -p git-core`, `cargo test -p app` (1001 passed, 1 ignored), git 2.56.1.
- Not verified: Windows and macOS, git 2.31, PGP-signed tags; the app was not run (no visible change).

### M2.S10 — List submodules and read credentials safely
- `submodule.rs`: when `submodule status` fails and some gitlink has no `.gitmodules` entry, it is asked again for the named gitlinks only (literal pathspecs; none named gives an empty list). Other failures keep their error.
- `credential.rs`: an empty `GIT_ASKPASS`, so git runs no askpass program.
- Tests: `tests/submodule_mapping.rs` (4), `tests/credential_fill.rs` (3, unix, isolated config and fake helper). Per the implementer, 4 failed on the old code; the other 3 guard kept behaviour.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (all passed), git 2.56.1.
- Not verified: Windows (also whether an empty variable reaches git there) and macOS; a credential helper with a window of its own; the app was not run (no visible change).

### M2.S11 — Stop git's child processes on cancel
- `process_tree.rs` (new, private): a cancel lists the processes with `ps`, sends SIGTERM to git and its descendants through `kill`, waits up to 2 s for git, then kills it as before. Each tool is limited to 2 s; if the listing fails, git alone is killed. Windows: `taskkill /T /F` for fetch, clone and push.
- `network.rs`: fetch, clone and push stop the whole tree; a pull stops only its direct `git fetch` with descendants; submodule update is unchanged.
- Found and done here: the fast-forward of a cancelled pull did not run to its end as the plan assumed. The reader closed the pipe, and git died on its next progress line with one of several files checked out. The pipe of a pull now stays drained.
- The plan's `ps -o pid=,ppid=,args=` became one `-o` per column: by the POSIX and BSD rules the rest of the list would be the header of the first column.
- Written by the main session (risk step on the session model).
- Tests: `tests/network_cancel.rs` (7), 5 unit tests in `process_tree.rs`. On the old code the cancelled `fetch --all`, the cancelled pull and the pull cancelled in its fast-forward failed; so did the two fake-`ps` tests, because no `ps` was asked. `tests/network_prompt_return.rs` passes unchanged.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test` for git-core, git-graph, forge, ui and app (1001 passed, 1 ignored), git 2.56.1; `cargo check -p git-core` for x86_64-pc-windows-gnu and aarch64-apple-darwin.
- Not verified: running on Windows (`taskkill`) and macOS (`ps`, `kill`), git 2.31; the app was not run (no visible change).

## 2026-12-24 — close:M2, session 29
Milestone review: PASS (`finalize-M2.md`). Fixed: pipe of a cancelled submodule update stays open; `NotRemoved` only for nested repositories; test for the `read_blobs` stderr drain. Full M2 check green (1824 tests).
Not verified: Windows and macOS; a real git 2.31.

## M3 — App services

### M3.S1 — Coalesce quiet status refreshes in Changes
- `changes_view.rs`: `refresh_quiet` during a read or an action only marks a further read; the running answer is applied, then one read starts. `refresh()` still supersedes; an action's own status clears both marks; a failed action or commit runs the wanted read.
- Tests: 5 in `changes_view.rs`; the five-calls one was seen failing on the old logic (5 reads), as reported by the implementer. The error path of `finish_commit` has no test of its own.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo test -p app` (1006 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; the app was not run (no visible change).

### M3.S2 — Coalesce worktree and sidebar reloads
- `worktrees_model.rs`: new `reload_quiet`, one more read after a running one; `reload` still supersedes. `repo_view.rs`: the same for the sidebar lists, the coalesced load keeps its own `PrTrigger`; `resume`, `flush_watch` and the fingerprint check (`Cause::Outside`) use the quiet paths.
- Tests: 4 new; the five-reloads one was seen failing without the fix (5 reads), as reported by the implementer. `hosting_sync` is not observed, only the trigger bookkeeping.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo test -p app` (1010 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; the app was not run (no visible change).

### M3.S3 — Never lose a check for outside changes
- `repo_view.rs`: a check skipped for a running job is recorded; new `job_finished` ends the background fetch, network jobs, ref actions and bulk runs and runs it. Fingerprint reads coalesce (one in flight, then one more).
- Tests: 5 new; the implementer saw all of them and the existing bulk-resume one fail with the fix disabled.
- For M3.S4: a repeat after a read in flight can run one check in a view parked meanwhile (harmless, as a re-baseline already could).
- Verified by the main session: fmt, clippy `-D warnings`, `cargo test -p app` (1015 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; the app was not run (no visible change).

### M3.S4 — Resume and focus without duplicate reads
- `repo_view.rs`: resume and window activation record the quiet reads they owe (`CatchUp`); the fingerprint check starts only what its own reload did not cover, or all of them at once when it cannot run. `changes_view.rs`: a test-only read counter.
- Tests: 5 new; with the reads made eager again the resume, repeated-check and activation ones fail (checked by the main session). The job and re-baseline ones pin behaviour.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo test -p app` (1020 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; the app was not run (no visible change).

### M3.S5 — Let the background fetch recover and never ask
- New `app/src/stall.rs`: a thread cancels the background fetch after 10 minutes without output; the limit is a view field so tests shorten it.
- `git-core/src/network.rs`: a context without `GIT_TERMINAL_PROMPT=1` gets an empty `GIT_ASKPASS` and `SSH_ASKPASS` with `SSH_ASKPASS_REQUIRE=force`, under the context's own variables.
- Tests: 6 in `git-core/tests/network_no_prompt.rs`, 2 in `repo_view.rs`; the implementer saw each fail without the fix or under a matching mutation.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo test -p git-core` (all passed), `cargo test -p app` (1022 passed, 1 ignored).
- The implementer saw `git::tests::hung_executable_times_out` (git-core, untouched) fail once under high load; it passed on the next run and on the main session's.
- Not verified: Windows and macOS; a real locked SSH key; the app was not run (no visible change).

### M3.S6 — Retry a failed update download
- `update_check.rs`: the release to download stays pending after a download error and is tried again after 15 minutes; any other error drops it; it is also dropped when the channel changed, so a Beta release is not downloaded after a switch to Stable.
- Tests: 3 new for the pure functions; the assignment that replaces the pending release after a check is not tested (it is inside `start`).
- Verified by the main session: fmt, clippy `-D warnings`, `cargo test -p app` (1025 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; a real failing download; the app was not run (no visible change).

### M3.S7 — Keep a failed settings save and save before updating on quit
- `main.rs`: a failed save leaves the settings dirty without a retry loop; the quit hook flushes them before the staged update is applied (`save_then_update`).
- `settings.rs`: snapshots are numbered (`next_sequence`, `save_snapshot`), so a late older one does not replace a newer file.
- Tests: 6 new. Per the implementer, 5 fail with their fix disabled; the sixth (a change during a failing save is saved once more) guards existing behaviour.
- Verified by the main session: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p ui`, `-p app` (1031 passed, 1 ignored).
- Not verified: Windows and macOS; a real quit with a staged update; the app was not run (no visible change).

### M3.S8 — Merge settings written by a second process
- New `settings/merge.rs`: a pure three-way merge (loaded or last saved, about to be saved, on disk). `settings.rs`: a save takes `settings.json.lock` (2 s at most, then goes on with a warning), reads the file again and merges only when its content is not what this process last read or wrote; otherwise it writes exactly the snapshot as before.
- `main.rs`: `AppSettings` keeps the store it was loaded from instead of a path, and has a constructor; the test fixtures changed mechanically.
- Tests: 12 for the merge, 6 for two stores on one path. With the merge disabled the three two-process ones fail (checked). The held-lock test asserts only the lower time bound.
- Verified: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test -p app` (1049 passed, 1 ignored).
- Not verified: Windows and macOS (file lock, rename while another process reads); two real app processes; the app was not run (no visible change).

### M3.S9 — Compute the quick-create path off the UI thread
- New `app/src/path_preview.rs`: a path request (no disk) and a per-view preview with a generation check; the Worktrees page and the switcher show the first candidate free among the listed worktrees until the background answer arrives. `create` looks for the free folder in its background task; the "creating" toast follows it.
- Tests: 5 new; per the implementer the two "found on disk", the older-text and the late-folder ones fail under a matching mutation; the keep-previous-answer one was not mutated.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo test -p app` (1054 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; the app was not run (no visible change).

### M3.S10 — Show git prompts in the window that started the job
- New `app/src/wake.rs` (std-only channel that wakes an async receiver; M3.S11 reuses it) and `prompt_router.rs` (one task without a timer: the job's window, else the active workspace window, else any, else "cancel").
- `network_service.rs`: one queue for both kinds of prompt; a `JobOrigin` (repository, window) in every interactive job, which is now always registered. `workspace.rs`: prompts queue per window, the 120 ms poll runs only while a prompt dialog is open; a closed window cancels its open questions and hands the queued ones to another window.
- Tests: 5 for the channel, 6 with two windows, 5 for job origins. Per the implementer, routing, poll end, release hook and two origin tests fail under a matching mutation. The lines of the clone dialog and the bulk run that read the window's id have no test of their own.
- Done here beyond the plan: an open prompt was not cancelled when its window closed (see `decisions.md`).
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo test -p app` (1070 passed, 1 ignored), `cargo build -p app`.
- Not verified: Windows and macOS; real credential and host-key prompts in two real windows (the app was not run: it would use the developer's real settings).

### M3.S11 — Wake on watcher signals instead of polling
- `repo_view.rs`: `WATCH_POLL` and its timer are gone; `drain_watch_signals` awaits the wake channel and handles everything queued in one update. `wake.rs`: `recv_batch`.
- Tests: 4 new (2 for the batch, 2 for the drain). Per the implementer the two drain tests fail when the loop is a timer poll. The cross-thread one needs `allow_parking`: the test scheduler rejects a wake from a foreign thread.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test -p app` (1074 passed, 1 ignored).
- Not verified: Windows and macOS; the real watcher feeding the drain (it is never started in tests and the app was not run).

### M3.S12 — Do not repeat a download that failed on the local disk
- `forge`: new `ApiError::LocalFile` for creating, writing and renaming the downloaded file. `updater.rs`: `stage_download_error` maps it to `UpdateError::Io`, so the release is dropped until the next check; other download errors are retried as before.
- Tests: 4 new (3 in forge: parent is a file, rename fails, full disk via `/dev/full`; 1 in app for the mapping and `after_stage_error`). No mutation run.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p ui`, `-p forge` (152 passed, 1 ignored), `-p app` (1075 passed, 1 ignored).
- Not verified: Windows and macOS; a real update download onto a full disk; the app was not run (no visible change).

### M3 close — review
Review over 650226e..HEAD: three fixes (two in the settings merge for the recent list limit, one for the status reads after a watcher RESCAN), each with a test seen failing first. Full M3 check green, 1909 tests. Receipt `finalize-M3.md`. Not verified: the app was not run.

## M4 — Rendering

### M4.S1 — Create tag without git on the UI thread
- `repo_view.rs`: Create tag takes the remote from the loaded sidebar lists (`default_remote_of`); before they are loaded it reads it on the background executor and then opens the dialog. A later ref dialog drops the pending one (`ref_dialog_generation`); `show_ref_dialog` builds the dialog. `ref_dialog.rs`: a test accessor only. Four new tests.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test`, `-p ui`, `-p app` (1913 passed, 0 failed).
- Not verified: Windows and macOS; the app was not run (no visible change).

### M4.S2 — Cheap history rows, account reads and change counters
- `history_view.rs`: a page is searched for the pending selection only in its own rows; `render_rows` copies three settings instead of cloning `Settings`. `repo_view.rs`: `account_settings` returns borrows. `changes_view.rs`: the counters are stored by `set_state`, the one place that writes the status state.
- Tests: three for selection restore, one for the counters in the view, one for sidebar redraws. The "second page" and "gone commit" tests guard unchanged behaviour and pass without the change; the own-rows test and the sidebar counter test fail without it (the counter one checked by the implementer).
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (1918 passed, 0 failed).
- Not verified: Windows and macOS; the app was not run (no visible change).

### M4.S3 — Drop superseded detail and diff reads
- `repo_view.rs`: the details and diff reads are kept in `details_task` / `diff_task`; `changes_view.rs`: the diff and conflict reads in `diff_task`. A new selection replaces the task and clearing drops it, so a read that has not started never runs. Generation checks unchanged.
- Tests: three (commits, files of a commit, Changes files with conflicts), counting reads inside the background closure. All three fail with the superseded tasks detached again (checked).
- Verified: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo test -p app` (1089 passed, 1 ignored).
- Not verified: Windows and macOS; the app was not run (no visible change).

### M4.S4 — Build each syntax configuration once
- `syntax.rs`: one `static OnceLock` per language (`shared_config`); `highlight_text` takes `&HighlightConfiguration`; a failed build is remembered and logged once. `config()` still builds afresh, for the tests.
- Tests: two — one build across two threads and a repeat call; shared spans equal fresh spans for all 17 languages. One existing test lost a `mut` (`&mut config` → `&config`), which clippy rejects with the new signature; its assertions are unchanged.
- Measured (release, 300-line file, mean of 10): Rust config 18.2 ms / highlight_text 3.1 ms; TypeScript 5.5 / 4.0; C++ 19.5 / 4.3.
- Verified: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo test -p app` (1091 passed, 1 ignored).
- Not verified: Windows and macOS; the app was not run (no visible change).

### M4.S5 — Virtualise the commit details file list
- `repo_view.rs`: the changed-file list is a `uniform_list` (`render_file_rows`) inside the element that keeps the focus, key context and actions; `files_scroll` is a `UniformListScrollHandle`, still not reset for a new commit, as before. Scrollbar is `Scrollbar::uniform`.
- Tests: five on a 1,000-file commit. Only the virtualisation one failed before the change; geometry, End/Home, wheel + click/right-click and arrows after scrolling the clicked row away guard unchanged behaviour. The menu test checks that an overlay opened and the selection moved, not the menu's entries.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (all passed; app 1096, 1 ignored).
- The implementer made part of its edits through the shell, against the step protocol; the diff was read in full.
- Not verified: Windows and macOS; the app was not run (the on-screen comparison is M4.S11).

### M4.S6 — Virtualise the Changes file lists
- `changes_view.rs`: the three groups share one `uniform_list` path (`render_group_rows`); each group has a scroll handle and a focus handle (`FileList`) that takes the focus of a row no longer drawn; key caps and tooltips are computed once per group; the conflict menu scrolls an off-screen row into view and takes its anchor from the scroll handle, so `conflict_row_bounds` is gone.
- Main session added, after reading the diff: an emptied list takes no focus (a second Space would have unstaged the only file) and starts at the top again after a reload, both as before; one test each, both fail without the fix.
- Tests: eight in total. The four focus/menu ones fail without their part of the change (checked by the implementer); the virtualisation one does not compile on the old code, so it was not run there; the geometry one guards values measured on the old code.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (all passed; app 1104, 1 ignored).
- Not verified: Windows and macOS; the app was not run (the on-screen comparison is M4.S11).

### M4.S7 — Memoise the sidebar nodes
- `repo_view.rs`: `sidebar_rows` keeps the built nodes and row identities in an `Rc`, keyed by the history entity and `meta_version`, a counter of `sidebar_extras` writes, the `hosting_view` pointer, filter, expansion, selection and the remote displays; the row callbacks share the `Rc`, only the `Tree` still takes a copy of the nodes each frame. `tree_nodes` is unchanged.
- `sidebar.rs`: a collapsed remote only counts its branches; sort keys are computed once; `Expansion` is `PartialEq`.
- Tests: five (no rebuild on redraw; rebuild and new state for each input; a collapsed remote sorts nothing). Not run against the old code: they use the new cache and counters.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (all passed; app 1109, 1 ignored).
- Not verified: Windows and macOS; the app was not run (the on-screen comparison is M4.S11).

### M4.S8 — Draw the sidebar tree in a cached view
- New `sidebar_tree.rs`: `SidebarTree` holds the rows, the scroll handle and a weak `RepositoryView`, and builds the `Tree` with its callbacks. `repo_view.rs` embeds it cached, and uncached in a frame with new rows or a reveal; the scrollbars and the second frame of `toggle_node` stay. Five methods became `pub(crate)`; the click action moved into `activate_sidebar_row`.
- `ui/.../tree.rs`: a left or right press notifies the marker state. GPUI already refreshes the window on such a press unless the default was prevented, so this is a safeguard: the test in `lists.rs` prevents the default to prove it, the app test of the marker passes without it.
- Tests: nine in `repo_view.rs`, one in `lists.rs`. Checked by the implementer: always cached fails eight tests (first frame, wheel, range, reveal, menu, badge, and the existing F2 and Enter ones); never cached fails all nine; without the notify the `lists.rs` test fails for either button. A reveal with unchanged rows has no test: it cannot happen today.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (all passed; app 1118, 1 ignored).
- Not verified: Windows and macOS; the app was not run (the on-screen comparison is M4.S11).

### M4.S9 — Draw the activity grid in a cached view
- New `activity_grid.rs`: `ActivityGrid` holds the heatmap inputs; the strip embeds it cached, and uncached in a frame with new inputs. The strip is notified by History only when the day filter or its count changes. `ui/.../heatmap.rs`: `Heatmap::size`; hover, cursor move and click notify the keyed state instead of `window.refresh()`.
- Tests: five in `repo_view.rs`. The implementer checked by mutation that each fails without its part (cache off, always cached, observer always notifying, no hover or cursor notify, wrong size). The notify in `on_click` has no test of its own. Grid bounds were measured on the old code and are asserted.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (all passed; app 1123, 1 ignored).
- The implementer ran `cargo fmt --all`, which rewrote `repo_view.rs` from the shell; the diff was read in full.
- Not verified: Windows and macOS; the app was not run (the on-screen comparison is M4.S11).

### M4.S10 — Extend the set of commits known to the host page by page
- `hosting_status.rs`: `reach_start` / `extend_reach` visit only new rows (one pass, `--date-order`); start over on changed tips, another row generation or fewer rows. `reachable`, `set_reach`, `reach_outdated`, `remote_tips` are test-only now. `history_view.rs`: `row_generation`, `commits_from`; `reachable_from` removed. `repo_view.rs`: `refresh_reach` uses them.
- Tests: four (300 generated graphs against `reachable` after every page; only new rows visited; start over; amend with an equal row count in a real repository). The implementer checked by mutation that dropping the generation bump or comparison fails them. The old code was not run against them.
- Verified by the main session: diff read, fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace --no-fail-fast` (all passed; app 1127, 1 ignored). The first run had one failure in the untouched `git-core`, `git::tests::hung_executable_times_out`; it passed on the rerun.
- Not verified: Windows and macOS; time at 100,000 commits not measured; the app was not run (no visible change).

### M4.S11 — Look at the running app
- Release builds of M4's start (`d2ae0449`, sha256 `ba7120bb…`) and of HEAD `967c338` (`c124c045…`), each run under Xvfb (1600x1000, window 1200x800, dark theme, split diff, software GL, no window manager) with a throwaway `HOME`/XDG/`GNUPGHOME`, no D-Bus or SSH agent, telemetry, update check and background fetch off. Generated repository: 421 commits with 10 merges, 500 branches, a 1,000-file commit, 2,000 untracked files and one modified 300-line file.
- Look: 18 scripted states (History, sidebar scrolled/collapsed/end, commit files, activity hover, day filter, Me/Everyone, Changes, split and unified diff, list scrolled). 14 are pixel-identical. The other 4 differ only in the thumb of the Changes "Unstaged" scrollbar. Cause, seen at the end of the list: before M4 the last rows were cut off under the "Staged" header (`file_1999` could not be scrolled into sight, the thumb was hidden there); now the last row shows in full and the thumb reaches the bottom. M4.S6 fixed it; kept. New test `the_last_row_of_a_long_list_can_be_scrolled_into_sight`: passes on HEAD, fails on `d2ae0449` (row overlaps the staged row's header).
- CPU time of the app process, ms, median of 3 runs, 120 wheel events at 0.1 s each, old → new: sidebar 7220 → 3230; history 11090 → 4510; commit files 7480 → 2190; Changes list 11700 → 1770; split diff (with the 2,000-file list beside it) 11700 → 1830. The old build was CPU-bound in most of these, so its figures are lower bounds. Software rendering is included: compare the builds, not the absolute values. Activity hover CPU was not measured (no scroll there).
- Verified: fmt, clippy `-D warnings`, `cargo test -p app` (1128 passed, 1 ignored), `cargo test -p ui`, `cargo build -p ui --examples`. Screenshots were not kept in git; the worktree, profiles and build folders were removed.
- Not verified: Windows and macOS; a real GPU and window manager (Wayland); light theme.

### M4.S12 — Stop tests failing with 'Text file busy'
- A `sh` process now writes the scripts of `git::tests::hung_executable_times_out`, `merge_ops` `rejecting_pre_merge_commit_hook_is_a_stopped_merge` and `network_ops` `multi_push_gives_the_hooks_reason_for_a_declined_target` (on Unix; Windows keeps `fs::write`). Assertions unchanged, no product code.
- Verified: fmt, clippy `-p git-core --all-targets -D warnings`, `cargo test -p git-core` (all passed), 400 runs of the `git::` and `ssh::` unit tests with 0 failures (before: 18 of 400).
- Not verified: Windows and macOS.

### M4 close review
- Fixed in `changes_view.rs`: a list no longer takes or keeps the row keys once it is emptied or a status read moved the selection to another group. In `repo_view.rs`: a late Create tag dialog is dropped when another layer is open. Three tests, each seen failing first. Part of the edit in `changes_view.rs` was made through the shell.
- Verified: fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (1964 passed). Receipt: `finalize-M4.md`.

## M5 — Structure

### M5.S1 — Move the tests of the seven largest files out
- `repo_view`, `history_view`, `changes_view`, `project_session`, `sidebar`, `conflict_editor`, `welcome`: `mod tests;` with `<module>/tests.rs`, one commit each. Cut by script, indented by rustfmt; in `repo_view/tests.rs` seven continuation lines of one sum, which rustfmt leaves alone, were dedented (whitespace only).
- `m5-moved.py ab63bd5`: `+7 ;` (the seven `mod tests;`), `-14 {` `-14 }` (seven `mod tests` bodies, and seven closure bodies rustfmt unbraced after the dedent).
- Verified by the main session: product part of each file identical to before; each test body equal to the old one ignoring whitespace, commas and braces; string literals identical (the one mismatch my regex printed for `welcome` is a doc comment); fmt, clippy `-D warnings`, `cargo test -p app` (1131 passed, 1 ignored), `m5-tests.sh`. The implementer compared the full test names before and after: identical.
- Not verified: Windows and macOS; the intermediate commits were not built one by one after the implementer's rebase of its own unpushed commits.

### M5.S2 — Share the test fixtures
- `test_support.rs` has `run_git`, `commit_file` (adds one file), `set_settings`, `open_test_window` (no parking, no activation). Local git, commit, settings and window helpers of the app's tests are gone; some modules import the shared ones under the old local name (`as git`, `as commit`).
- Remain: `welcome_activity.rs` `commit` (own email, `--allow-empty`), `repo_view/tests.rs` `commit_at` (dates, emails), `worktrees_model.rs` `commit` (message differs from content; uses `run_git`), `repo_view/tests.rs` two `set_global` inside `view.update`/`assert_rebuilds` (no `TestAppContext`), `repo_watch.rs` (watcher against plain git), `main.rs` `AppSettings` literals, the `Blank` window in `welcome/tests.rs` (other options).
- Replaced helpers now commit as "Test" without the machine's git configuration (before: some as "Test User" with it); no assertion changed. One `.trim()` added in a `palette` check because `run_git` does not trim.
- Verified by the main session: full diff (test code only); fmt, clippy `-D warnings`, `cargo test -p app` (1131 passed, 1 ignored), `m5-tests.sh`.
- Not verified: Windows and macOS.

### M5.S3 — Draw diff rows in one place
- New `diff_rows.rs`, used by the details dock and Changes; two commits: the verbatim move out of `repo_view.rs`, then Changes switching to it. `SplitStyle` carries what differs per pane (row id, debug selector, fill of a missing half, syntax colours). `emphasized_text` is gone; `render_unified_rows` stays in `ChangesView`.
- New test `emphasis_without_spans_gives_byte_exact_runs` (multi-byte text; ranges at start, middle, end). Adjacent emphasis ranges now give one run instead of two (same look).
- Verified by the main session: full diff; fmt, clippy `-D warnings`, `cargo test -p app` on the move commit (1131 passed, 1 ignored) and on the result (1132 passed, 1 ignored), `m5-tests.sh`, `cargo build -p app`.
- Not verified: the look of the two panes (step S18); Windows and macOS.

### M5.S4 — Split sidebar.rs
- `sidebar/menu.rs`, `sidebar/tree.rs`, `sidebar/worktree_panel.rs`, one commit each (`f033fe3`, `4514d4f`, `76c59a7`); `sidebar.rs` 2073 → 218 lines. Callers outside `sidebar` unchanged. `sidebar_menu` and `sidebar_nodes` are now `pub(super)` (no caller outside). `sidebar_tree.rs` got a two-line module comment only.
- `m5-moved.py a8acebc`: all gains are visibility words, `mod`/`use` lines with their names, module comments and punctuation of these; the only loss is one `[`sidebar_nodes`]` doc link, now `sidebar_nodes_with`.
- Verified by the main session: line comparison of the old file with the four new ones ignoring visibility (only imports and module docs differ); fmt, clippy `-D warnings`, `cargo test -p app` (1132 passed, 1 ignored), `m5-tests.sh`.
- Not verified: Windows and macOS.

### M5.S5 — Move the conflict model out of the editor
- `2cccac3`: `box_style` is a free function in `conflict_editor.rs`. `e4d7efb`: pure model in `conflict_editor/model.rs`; all 24 tests in that module's `tests.rs` were model tests and moved to `conflict_editor/model/tests.rs`. A third commit puts the `view state` heading back into the parent.
- `m5-moved.py 2cccac3 e4d7efb`: gains are 25 `pub(super)`, `mod`/`use` lines with their names, `super::ROW`, the new module comment of `model.rs` and the reworded one of the parent; the only loss besides that wording is the `pure model` section heading.
- Verified by the main session: diff of the `box_style` commit; line comparison of the old file with the two new ones ignoring visibility (only imports, `mod model` and module comments differ); fmt, clippy `-D warnings`, `cargo test -p app` (1132 passed, 1 ignored), `m5-tests.sh`; no `gpui`/`ui` import in `model.rs` (`ui::TextArea` only in a doc comment).
- Not verified: Windows and macOS.

### M5.S6 — Merge the small duplicates
- One commit each: `4d52e1c` `unix_now` in `format.rs` (both copies gone); `82b42e2` `pr_logic` uses `error_dialog::raw_output`; `ac878cc` `updater::verify` and `worktrees_model` are `#[cfg(test)]`; `7c3d431` the two doc comments moved; `d31939f` `form_field.rs` `field_shell` (control now optional), with thin wrappers `field` (create PR, drops an empty help) and `required_field` (ref dialog, always the star).
- New tests `an_empty_help_text_lays_out_like_no_help` (fails without the filter: 67px against 43.5px) and `a_field_without_a_control_is_its_label_and_error`; new test helper `test_support::measured_heights`.
- Verified by the main session: full diff; fmt, `cargo build -p app`, `cargo build -p ui --examples`, clippy `-D warnings`, `cargo test --workspace` (app: 1134 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the look of the three dialogs (step S18); Windows and macOS.

### M5.S7 — One folder picker and Locate check
- New `folder_picker.rs`: `Browse`, `pick_folder(prompt, cx)`, `picker_failed`, `LocateOutcome`, `locate_outcome`, and `locate_root`, which returns the root or shows the error toast for both Locate callers. `PickerOutcome` and `locate_picker_failed` are gone. Prompts are unchanged per caller; the worktree dialog keeps its own error toast.
- The `locate_outcome` test moved to `folder_picker/tests.rs`; new tests for `Repository`, the three failed outcomes and the `picker_failed` text.
- Verified by the main session: full diff; `prompt_for_paths`, the picker-failed and the Locate error texts occur only in `folder_picker.rs`; fmt, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test -p app` (1139 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S8 — Move toolbar geometry and hosting out of repo_view.rs
- `f1dc4d9` `repo_view/layout.rs` (`TOOL_H` to `effective_sidebar_width`), `8033aea` `repo_view/hosting.rs` (the hosting `impl` and `From<&HostingState>`); `repo_view.rs` 8789 → 7773 lines. No file outside `repo_view` changed; `TOOL_H` is re-exported.
- `m5-moved.py 1c43445`: only gains, no token lost — `pub(super)`, `mod`/`use` lines with their names and paths, and the two new module comments.
- Verified by the main session: line comparison of the old file with the three new ones ignoring visibility (only `use`/`mod` lines and module comments differ); fmt, clippy `-D warnings`, `cargo build -p app`, `cargo test -p app` (1139 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S9 — Move the details dock out of repo_view.rs
- `repo_view/details_dock.rs` (`sync_details` to `set_diff`, `render_details` to `render_split_rows`, `full_message_text`, `muted_note`, `meta_row`), cut by script; `repo_view.rs` 7773 → 6626 lines. `repo_view/tests.rs` gained two imports (`CommitDetails`, `DOCK_HEADER`); no test changed.
- `m5-moved.py HEAD~1` on the move commit: only gains — `pub(super)` (6), `mod`/`use` lines with their names and paths, the `impl` header, the module comment, braces and the punctuation of signatures rustfmt re-wrapped. No token lost.
- Verified: line comparison of the old file with the two new ones ignoring visibility (only imports, module lines and three re-wrapped signatures differ); fmt, clippy `-D warnings`, `cargo build -p app`, `cargo test -p app` (1139 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S10 — Split history_view.rs
- Three move commits, cut by script: `history_view/columns.rs` (geometry and badge constants, badge fitting, `Columns`, `ResizeColumn`), `history_view/row_menu.rs` (`push_row_action` to the end of `impl RowMenu`), `history_view/render.rs` (`render_graph_header` to `status_strip`, `render_at`, text and skeleton helpers); `history_view.rs` 4971 → 2389 lines. No file outside `history_view` changed; `history_view/tests.rs` gained imports only.
- The re-export list keeps only what something outside uses: `badge_overflow`, `clipped_lanes` and `BadgeFit` are imported from `columns` directly.
- `m5-moved.py HEAD~1` on each move commit: only gains — `pub(super)`, `mod`/`use` lines with their names and paths, `impl` headers, module comments, braces and punctuation. No token lost.
- Verified: fmt, clippy `-D warnings`, `cargo test -p app` (1139 passed, 1 ignored), `m5-tests.sh` on each unit; for `render.rs` also `cargo build -p app` and a line comparison (the only lines missing from the new file are old import lines).
- Not verified: the running app (step S18); Windows and macOS.

### M5.S11 — Split welcome.rs and project_session.rs
- Four move commits, cut by script: `welcome/recent_row.rs`, `welcome/init_dialog.rs`, `project_session/bulk.rs`, `project_session/folder.rs`, with the units of the design. `welcome.rs` 2548 → 1741 lines, `project_session.rs` 2176 → 1620. No file outside the two modules changed; their `tests.rs` gained imports only. Unused imports were partly pruned with `cargo fix`.
- `m5-moved.py` on each move commit and against `1724d20`: no token lost. Gains are `pub(super)`, `mod`/`use` lines with their names and paths, `impl ProjectSession` headers, module comments, braces and punctuation; `crate::project_bulk::` is now written out in two `cfg(test)` accessors of `project_session.rs`.
- Line comparison of each old file with its new ones ignoring `pub(super)`: only imports, `mod` lines, module comments, `impl` headers, those two accessors and signatures rustfmt re-wrapped.
- Verified: fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo test -p app` (1139 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S12 — Settings state in its own module, with a reader
- `3a34832`: `app_settings.rs` holds `AppSettings`, `update_settings`, `save_settings`, `finish_save`, `flush_settings` and their tests; `main.rs` imports them, so `crate::AppSettings` stays. `save_then_update` and its test stay in `main.rs`, which uses two test helpers of `app_settings::tests`.
- `737cf04`: `read_settings` with `Settings::default()` as the fallback; the reads of the design go through it, the excluded ones are unchanged. One new test for the reader without and with the global.
- `m5-moved.py` on the move commit (reported by the implementer): no token lost; gains are `pub(crate)`, `mod`/`use` lines, the module comment and braces.
- Verified by the main session: diff read; fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (`app`: 1140 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S13 — Move network jobs out of repo_view.rs
- One move commit, cut by script: `repo_view/network.rs` (777 lines) with the units of the design; `repo_view.rs` 6609 → 5871 lines. `job_finished`, `network_busy`, `note_fetched`, `pull_then_push` and `stash_changes` stay. `repo_view/tests.rs` gained imports only.
- `m5-moved.py HEAD~1` on the move commit: no token lost. Gains are `pub(super)` (25), `mod`/`use` lines with their names and paths, the `impl` header, the module comment, braces, and `:`/`;`/`self` from these lines.
- Verified by the main session: line comparison of the old file with the two new ones ignoring visibility (only imports, the module line and comment, the `impl` header and three signatures rustfmt re-wrapped differ); fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace`, `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S14 — Move watching and parking out of repo_view.rs
- One move commit, cut by script: `repo_view/watch.rs` (781 lines) with the units of the design; `repo_view.rs` 5871 → 5117 lines. `note_fetched`, `park_state_for_test` and the other `*_for_test` accessors outside the moved range stay; `ParkState` is re-exported. `network.rs` and `repo_view/tests.rs` changed imports only.
- `m5-moved.py HEAD~1` on the move commit: no token lost. Gains are `pub(super)` (30), `mod`/`use` lines with their names and paths, the `impl` header, the module comment, braces and punctuation of these.
- Verified by the main session: line comparison of the old file with the two new ones ignoring visibility (only imports, the module lines and comment, the `impl` header and the `drain_watch_signals` signature rustfmt re-wrapped differ); fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (`app`: 1140 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the live watcher and the running app (step S18); Windows and macOS.

### M5.S15 — Move ref actions out of repo_view.rs
- One move commit, cut by script: `repo_view/ref_actions.rs` (725 lines) with the units of the design; `repo_view.rs` 5117 → 4426 lines. `default_remote_name`, `pull_then_push` and `stash_changes` stay. `watch.rs` is unchanged (it reaches `Cause` and `RefChange` through the parent's import); `repo_view/tests.rs` gained imports only.
- `m5-moved.py HEAD~1` on the move commit: no token lost. Gains are `pub(super)` (16), `mod`/`use` lines with their names and paths, the `impl` header, the module comment, braces and punctuation of these.
- Verified by the main session: line comparison of the old file with the two new ones ignoring visibility (only imports, the module line, the `impl` header and comment, and three signatures rustfmt re-wrapped differ); fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace` (`app`: 1140 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S16 — Move the sidebar pane out of repo_view.rs
- One move commit, cut by script: `repo_view/sidebar_pane.rs` (1214 lines) with the units of the design (`run_worktree_action` went with the worktree panel, its only user); `repo_view.rs` 4426 → 3255 lines. `sidebar_tree.rs` is unchanged; `repo_view/tests.rs` changed one import (`Point`). `set_sidebar_extras` and `tree_nodes` are `pub(super)` for the tests.
- `m5-moved.py HEAD~1` on the move commit: no token lost. Gains are `pub(super)`, `mod`/`use` lines with their names and paths, the `impl` header, the module comment, braces and the punctuation of these and of the `tree_nodes` signature rustfmt re-wrapped.
- Verified by the main session: line comparison of the old file with the two new ones ignoring visibility (only imports, the module line and comment, the `impl` header and the `tree_nodes` signature differ); fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo test -p app` (1140 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S17 — Move the drawing of Changes out of changes_view.rs
- One move commit, cut by script: `changes_view/render.rs` (1327 lines) with `render_merge_banner`, `render` to `render_commit_box`, and the helpers only they use (`bounds_probe`, `RowTips`, `row_context`, `side_id`, `conflict_width`, `status_letter`); `changes_view.rs` 3240 → 1941 lines. Staging, reading, selection and the conflict menu stay. `merge_banner_kind` and `message_counters` also stay: they are not row helpers. `render` and `status_letter` are `pub(super)`; `changes_view/tests.rs` gained imports of `status_letter`, `diff_width` and `split_width`.
- `m5-moved.py HEAD~1` on the move commit: tokens lost are only `FluentBuilder`, `InteractiveElement`, `ParentElement`, `StatefulInteractiveElement`, `Styled` (trait imports, replaced by `gpui::prelude::*` in `render.rs`). Gains are imports with their names and paths, `mod render`, the `impl` header, the two `pub(super)`, the module comment, braces and their punctuation.
- Verified: line comparison of the old file with the two new ones ignoring visibility (only imports, the module line and comment and the `impl` header differ); fmt, clippy `--workspace -D warnings`, `cargo build -p app`, `cargo test -p app` (1140 passed, 1 ignored), `m5-tests.sh`.
- Not verified: the running app (step S18); Windows and macOS.

### M5.S18 — Look at the running app after the split
- Release builds of M5's start (`7ed6c68`, sha256 `b05de6eb…`) and of HEAD `c3237f4` (`78a4cc18…`), each under Xvfb (1280x1024, software GL, no window manager) in a network-less namespace with a throwaway `HOME`/XDG/`GNUPGHOME` and no SSH agent. Generated repository with a merge, branches, a tag, a GitHub remote, staged, unstaged and untracked changes.
- Look the same (pixel-identical): History with unified and split commit diffs and the sidebar, Changes unified and split, a commit menu, Create branch with a name error, Worktrees, Welcome with an unavailable recent entry, New project with "This folder does not exist", and the picker-failed text of Welcome (Locate), Clone and Add worktree.
- Create pull request, with its push error, is pixel-identical too. It needs an account: a disposable `gnome-keyring` on a private D-Bus with a fake token; the developer's keychain was not used.
- Current build, without a click: an outside edit added `README.md` to Unstaged, and an outside commit appeared in History, the toolbar count and the activity strip.
- One state differed once: after the outside edit the thumb of the Changes diff scrollbar is sometimes drawn and usually not, until the mouse moves over the diff. Drawn in 2 of 12 runs of HEAD, 0 of 12 of `7ed6c68`, 1 of 6 of `d2ae0449` (before M4). Present before M4 and M5, timing dependent; not changed, reported as found work.
- No difference caused by M5, so no product change.
- Harness note: on a 1600x1000 Xvfb screen the pointer stops at x=1279, which made the diff layout switch look dead; on 1280x1024 it works.
- Verified: fmt, clippy `-D warnings`, `cargo test -p app` (1140 passed, 1 ignored), `m5-tests.sh`, `cargo test -p ui`, `cargo build -p ui --examples`. Screenshots, profiles, the worktree and the old build folder were removed.
- Not verified: Windows and macOS; a real GPU, window manager and native folder picker (no portal here); light theme.

## Final session
- Reviews, fixes and their verification: `finalize.md`. Report: `REPORT.md`.
- Not verified: the call from `start_watcher` into the first check has no test (starting is off in tests), it was only seen to work in the running app; a real stalled ssh connection (only a scripted git that prints nothing); the round 2 fixes on screen.
