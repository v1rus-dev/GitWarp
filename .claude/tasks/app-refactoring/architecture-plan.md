# Plan — app-refactoring

Complexity: 9 (git write paths, concurrency, wide file moves). Tests are required.
Evidence and fixes: `audit/git-core.md` (G), `audit/services.md` (S), `audit/ui-performance.md` (U),
`audit/architecture.md` (A). "G4" means finding 4 of that file. The audit is input, not truth: confirm each
finding in the current code before changing it, and drop with a note what does not hold.

## Outline
| Milestone | Content | Findings |
|---|---|---|
| M1 | Data safety and the idle watcher loop | S1, S11, G1–G5, G10, G11, S6 |
| M2 | git-core and forge reliability and speed | G6–G9, G12–G14, G "below the cut" defects; S7 timeout part |
| M3 | App services | S2–S5, S7–S10, S12 |
| M4 | Rendering | U6, U12, U11, U10, U5, U4, then U2, U1, U3A; measure; then U3B, U8, U9 if they still pay off |
| M5 | Structure | A1, A5, A2, A3, A4, A14, A8, A6a–c, A7, A9, A10, A12, A11, A6d–g, A13 |

Rules for M5: one move per commit, never mixed with a logic change; compare `cargo test -p app -- --list`
before and after; `pub(super)` over `pub(crate)`; follow "Rules for the unattended run" in the audit.

## M1 — design
`audit/red-team-m1.md` (R) is binding: it corrects the audits, with reproduced cases. Read the gaps named for your step.
- **S1 watcher loop (R10).** `repo_watch.rs`, `signal_of`: ignore `EventKind::Access(_)` except `Close(Write)`; the `need_rescan` check stays outside the kind filter.
- **S11 late git folders (R9).** Run the new-folder thread on all platforms and in both modes, without requiring a root; only the work-tree folder part stays Linux + Normal. On create, rename or remove inside the git or common dir recompute `watch_plan`, watch what is not watched, drop vanished entries from the watched set, emit the kind of each newly watched folder.
- **G1 branch_merged (R2, R7).** Resolve local names as `refs/heads/<name>`, remote ones as `refs/remotes/<name>`, in merge, preview, `first_parent_log` and `is_ancestor` too; keep git's default merge message for the short name through `git fmt-merge-msg`. Rebase and squash checks both compare `patch-id --verbatim` ids, never `git cherry`; a range with merge commits is unproven; below git 2.39 both return false so the dialog asks. Check every caller of `resolve`.
- **G2 cherry-pick/revert (R1).** Refuse before starting when `operation()` is not None, `<git_dir>/sequencer` exists, or paths are unmerged. No new `Operation` variant. Abort only what this call began.
- **G3 stash_save.** Compare the `refs/stash` oid before and after; return true only when it changed.
- **G4 staging (R3, R6, R8).** Stored bytes equal what `git add` would store: untracked patches come from git's converted content (scratch index, `add -N`, `diff`). `DiffLine.cr`, `FileDiff.lossy` and `FileDiff.whitespace` carry what `build_patch` needs; `\r` never enters `DiffLine.text`; `worktree_file` is unchanged. Stage: `new_start = old_start + net of earlier picked hunks`. Unstage: keep `new_start`, `old_start = new_start - net of earlier picked hunks`. Adjust by one when a side has 0 lines; `Added` patches keep their starts. `--unidiff-zero` at 0 context; mirrored selection in reverse. Line picks are refused when whitespace is ignored; whole-hunk picks keep today's behaviour.
- **G5/G11 config.** `-c` overrides for `i18n.logOutputEncoding`, `diff.suppressBlankEmpty`, `diff.mnemonicPrefix`, `diff.noprefix`; remove inherited `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, then set the scratch index where used. `head()` reads the full ref.
- **G10/S6 SSH (R4, R5).** `HostKey` gains the raw scanned line; `trust_host_key(target, &keys)` and `replace_host_key(target, &keys)` write exactly those lines without rescanning; replace validates `keys` before removing the old entry. Inner functions take the known_hosts path and a scanner closure for tests. Replace a stored entry only when the new line is `ssh-ed25519` and the stored one is not. `host_argument` for both cache read and write.

## M1 — found work (S9–S11)
Checked on 2026-12-24 with git 2.56.1 and OpenSSH 10.6 in throwaway folders.
- **F1 deleted file (S9).** `git apply --cached` refuses a "deleted file" patch that leaves lines. The same patch as a modification, without a mode line, works and keeps the index mode (100644 and 100755). The fixed `deleted file mode 100644` is a second defect: git refuses to stage a deleted symlink with it ("wrong type"), and applied in reverse it puts an executable or a symlink back into the index as a plain 100644 file. With the real mode all three cases are right. Take it from the diff header, as `new_file_mode` does.
- **F2 check-ignore (S10).** The only production git call in `app` that bypasses `Git::command`.
- **F3 damaged known_hosts (S11).** With a malformed line `ssh-keygen -R` exits 1 and edits nothing, but `ssh-keygen -F <host> -f <draft>` still exits 0 and prints `# Host <host> found: line <N>` for plain and hashed entries. When `-R` fails, drop those lines from the draft by number. Lines reported with the suffix `CA` or `REVOKED` stay: `-R` keeps them too. When `-R` fails it writes no backup, so the fallback must keep the previous content for `known_hosts.old` itself. `forget_host` already returns the error and stays as it is.
- **F4 speed of the trusted-host list.** No AC needs it: see `followups.md`.

## M1 — red milestone check
Not a code defect: `/tmp` was full and the `ui` doctests could not be linked. `env.sh` moves `TMPDIR` to disk; S1–S11 stand as they are and no step is added.

## M2 — design
Checked on 2026-12-24 in the current code, with git 2.56.1 in throwaway folders and in the git 2.31.0 sources. No old git was run.
- **G6 child runner (S1).** New private module in git-core with two pieces: a stderr drain on a thread, and "run with this stdin", which writes from a thread and collects stdout and stderr. `activity`, `commits_on_day`, `LogStream` and `CommitCount` share the drain. `commit`, `apply_patch`, `credential`, `patch_ids`, `stripspace`, `fmt-merge-msg`, `hash-object` and `update-index --index-info` share the second one. When git fails, return git's error; a write error counts only when git succeeded, and `patch_ids` keeps ignoring it. `read_blobs` streams and stays, but must not hang on stderr.
- **G7 cancel (S2).** `run_streaming_inner`: poll `try_wait`; the end of git ends the job, not the end of the pipe. After a normal exit keep reading until the pipe closes or a short, bounded drain is over; what git itself wrote is already in the pipe. After a kill do not join the readers. Stdout of `push --porcelain` needs the same treatment. One function handles a line in both the loop and the drain: today the drain never sets `changed`. `clone` removes its folder right after the kill, while a dying child may still write there: retry the removal for a bounded time.
- **G8 messages (S3).** A progress line is `<text>: <n>% (<a>/<b>)…`, also with a `remote: ` prefix. Everything else is kept, including refs and URLs with `%`; the same matcher feeds `parse_progress`. Keep the first and the last lines with a mark for what was left out.
- **G9/S7 download (S4).** ureq 3.5.0 has `timeout_per_read`, which restarts on every read: that is the stall limit. `timeout_recv_body` and `timeout_global` cover the whole body and would cut slow downloads. Reads cannot be interrupted, so the request and the reads run on a helper thread with a bounded channel, and the caller polls `cancel`. The helper ends by itself at the stall limit. The file, the progress callback and the rename stay on the caller's thread.
- **G12 worktrees (S5).** 2.31 prints the same records with newlines instead of NUL. Only a lock reason is C-quoted there; paths are not.
- **G13 many paths (S6).** `add`, `restore` and `rm` take `--pathspec-from-file=- --pathspec-file-nul` in 2.31, and literal pathspecs still apply. `clean` does not: split its paths by total length (Windows allows about 32K characters). An empty list must stay a no-op.
- **G13b nested repository (S6).** `git clean -f` skips it and exits 0. After `clean`, a path that still exists is an error that names it; the other paths are still removed.
- **G14 status (S7).** `diff --raw --numstat -z` prints all raw records, then all numstat ones; a rename has two paths in both. `head_commit` returns `None` only when `HEAD` does not resolve; otherwise the failure is an error.
- **G14 commit (S8).** `diff-tree --root --diff-merges=first-parent <commit>` handles root, normal and merge commits in one call; the option exists in 2.31.
- **Tags (S9).** Lightweight: `--no-sign`. Annotated tags keep following the user's `tag.gpgSign`. Rename: drop the old signature from the message and use `--cleanup=verbatim`.
- **Submodules, credentials (S10).** `submodule status` stops at the first gitlink without a mapping. Only then, ask again with the paths that are both gitlinks in the index and listed in `.gitmodules`. `credential fill`: an empty `GIT_ASKPASS` makes git skip `core.askPass` and `SSH_ASKPASS`.

## M2 — found work (S11)
Checked on 2026-12-24 with git 2.56.1 on Linux, with a fake ssh that answers after 3 s.
- **F5 is real.** When only git is killed, by SIGKILL or SIGTERM, the per-remote `git fetch` of `fetch --all` and the `git fetch` of `pull` run on and still write `refs/remotes`; ssh stays alive in every case. With SIGTERM to the whole tree nothing was left and no ref moved. The app can cancel clone and the bulk Fetch, Pull and Push; M3 adds a deadline to the background `fetch --all`.
- **Unix.** On cancel, list the processes once (`ps -A -o pid=,ppid=,args=`), collect the descendants of the child, then send SIGTERM through the `kill` command, git first so that it starts nothing new. SIGTERM, not SIGKILL: git removes its lock files on it. Then wait for git for a short bounded time and fall back to `child.kill()`. The listing is bounded too; when it fails, do what is done today. Keep the search for descendants a pure function over the `ps` text, with a unit test.
- **No process group.** `process_group(0)` would be simpler, but it puts ssh in a background group: started from a terminal, an ssh that asks there would be stopped by the system and hang.
- **Pull.** Its second half, the fast-forward, writes the index and the work tree and must not be interrupted. Stop only the `git fetch` that is a direct child of the pull, with its descendants; any other child runs to its end, as today. A deeper `fetch` can belong to the checkout of a partial clone: leave it.
- **Submodule update** can also write work trees, and nothing cancels it today: it keeps the present behaviour.
- **Windows.** `taskkill /T /F /PID <pid>` from the system folder, without a console window, before `child.kill()`, for fetch, clone and push only. A pull keeps the present behaviour, because its phase is not known there; add that to `followups.md`.
- **Unchanged:** a call that ends normally stops nothing. A process that detached itself (an ssh ControlMaster, `gc --auto`, the credential cache) is no descendant any more and lives on.
