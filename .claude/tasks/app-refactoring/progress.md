# Progress — app-refactoring

## M1 — Data safety and the idle watcher loop

### M1.S1 — Stop the watcher reacting to git's own reads
- `crates/app/src/repo_watch.rs`: `signal_of` skips `Access` events except `Close(Write)`; the rescan check stays before the filter.
- Tests: `reads_by_git_do_not_signal` (real watcher, Linux) and `signal_ignores_reads_but_not_writes_or_rescans`; both failed before the fix.
- Verified: `cargo fmt --check`, `cargo clippy --workspace --all-targets -D warnings`, `cargo test -p app` (993 passed, 1 ignored).
- Not verified: watcher behaviour on macOS and Windows; the app was not run (no visible change).
