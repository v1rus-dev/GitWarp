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
