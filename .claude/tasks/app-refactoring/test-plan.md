# Test plan — app-refactoring

Band: complexity 9, tests required.
- Every bug fix: a regression test that fails on the old code. Say in `progress.md` how that was seen.
- git-core: integration tests in `crates/git-core/tests` on temporary repositories; staging tests assert exact index bytes (`git show :file`).
- app: existing gpui tests and `test_support.rs`; real-watcher tests are Linux-gated with generous timeouts.
- Rendering: `debug_bounds` or build counters, not wall-clock assertions.
- Pure moves: identical test list and pass count.
- Full gate: fmt check, clippy `-D warnings`, `cargo build -p app`, `cargo build -p ui --examples`, `cargo test --workspace`.
