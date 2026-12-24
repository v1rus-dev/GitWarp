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
