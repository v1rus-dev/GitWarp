# Decisions — app-refactoring

## M1 — Data safety and the idle watcher loop
- DECISION: M1.S2 merges by the short name while git reads it as exactly that branch, and by full ref plus `-m` only when it is ambiguous — always using the full ref would also change the reflog and `merge.log` text — drop `names_only` in `ops.rs` to always use the full ref.
- ASSUMPTION: the rebase check now reads at most 1000 target commits, as the squash check already did — keeps memory and time bounded; an older rebase merge is unproven and the dialog asks — raise the limit in `patches_merged`.
- ASSUMPTION: done in M1.S2: patches ignore `diff.ignoreSubmodules` and `diff.submodule` — a hidden submodule change gave a false "merged" — remove the two flags from `FULL_PATCH`.
- ASSUMPTION: M1.S3 also refuses a cherry-pick or revert during a stopped rebase, and while a leftover `SQUASH_MSG` marks a squash, though git itself may allow them — the plan refuses on any `operation()` — narrow the condition in `ensure_can_pick`.
- ASSUMPTION: M1.S3 keeps a `status` call in `stash_save`, only after a failed `git stash push` — in a clean repository without commits git fails where the app has always reported "nothing to stash" — remove the fallback to surface git's error.
- DECISION: M1.S4 adds public fields to `DiffLine` and `FileDiff` and the variant `Error::InexactDiff` — alternative: re-read the content when staging; the fields are what the red-team review requires — remove them together with `ensure_exact`.
- ASSUMPTION: the view of an untracked file now shows the converted content, so a Git LFS file shows its pointer, as tracked files already do — the shown lines must be the ones that get staged — call `raw_untracked_diff` for display only.
- ASSUMPTION: when git cannot convert an untracked file (read-only repository, filter with binary output) it is shown as before, but its parts cannot be staged — keeps the view working without storing wrong bytes — return the error from `untracked_diff` instead.
- ASSUMPTION: viewing an untracked file may write git's empty blob into `objects/` — `git add -N` does this, the object is harmless and the watcher ignores `objects/` — no switch exists; it needs another way to convert.
- ASSUMPTION: done in M1.S4: partial staging of a new file keeps the mode git reports instead of always `100644` — a symlink or an executable was stored as a plain file — drop `new_file_mode` in `build_patch`.
