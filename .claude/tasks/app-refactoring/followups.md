# Follow-ups — app-refactoring

- F4 (from M1.S8): `trusted_hosts_in` in `crates/git-core/src/ssh.rs` runs one `ssh-keygen` per `known_hosts` line, 1.2 s for 300 hosts (audit G10). It only slows the SSH settings page. Fix: pick the shown line per host first, or fingerprint the file in one call.

## From the M1 review
- Forget keeps `@cert-authority` and `@revoked` rows without saying so (`crates/git-core/src/ssh.rs`, `forget_host_in`).
- The per-session host cache survives Forget, so the next job skips the fingerprint dialog and ssh asks its raw question (`crates/app/src/network_ops.rs`, `settings_ui/ssh.rs`). Fix: clear the cache after `forget_host`.
- The fallback fingerprint (first 16 characters of the blob) is the same for every Ed25519 key; its line can still be approved (`ssh.rs`, `fallback_fingerprints`). Fix: return an error instead.
- Replacing or forgetting a host turns a symlinked `known_hosts` into a regular file (older behaviour, `ssh-keygen -R` does it too).
- The `known_hosts` lock does not cover other processes and the draft name is fixed (`ssh.rs`, `replace_host_key_in`).
- With whitespace hidden, staging a whole hunk can fail with `patch does not apply`, while the `WhitespaceIgnored` text suggests whole hunks (`status.rs`, `ensure_exact`).
- Conflict markers read `refs/heads/x` when a branch merged by full ref shares its name with a tag (`ops.rs`, `merge`).
- No test covers `logs/refs` being reported as STASH for a late folder (`repo_watch.rs`, `kinds_of_new_folder`).

## From the M2 planning
- Git matches every pathspec against every file, so staging all of a huge change set is quadratic inside git: `add` took 0.8 s, 1.8 s and 6.3 s for 5k, 10k and 20k paths, and `restore --staged` 38 s for 60k (git 2.56.1). M2 only removes the failure. `update-index -z --stdin` took 0.6 s for 60k, but it treats ignored files and nested repositories differently.
- The squash check buffers the whole `log -p` output, 12.8 MB for 1000 commits here (`branch_log.rs`; the audit calls it not urgent).
- `credential::approve`, `credential::reject` and `HeadCommit::short_oid` have no callers in the app; `with_engine` and `short_oid` are used by tests only. Removing them serves no AC.

## From M2.S11
- Windows: a cancelled pull stops only git itself, because it is not known there whether the pull is still fetching. Its `git fetch` can run on and move remote refs (`process_tree.rs`, `end_processes`).

## From the M2 review
- A pull into an unborn branch checks out inside `git pull` itself, so a cancel during the checkout kills it: partial work tree, possible stale `index.lock` (`process_tree.rs`, `stop`). Behaved the same before M2. Read in code, not reproduced. Fix: leave git running when the branch is unborn and no fetch child is found.
- When `ps` fails on Unix, a cancelled pull leaves its `git fetch` running, as on Windows (`process_tree.rs`).
- Windows: `taskkill /F` on a cancelled fetch or push may leave ref `.lock` files (`process_tree.rs`). Not verified.
- With `.gitmodules` deleted but not staged and an unmapped gitlink present, the submodule list is empty instead of an error (`submodule.rs`, `mapped_gitlinks`).

## From M3
- F7 (from M3.S10): a closed dialog stays in memory. `open_with_view` in `crates/ui/src/components/dialog.rs` builds the dialog once outside a draw; GPUI puts those elements into a thread-local arena that is never cleared, and their click handlers hold the dialog's state strongly. Whatever a dialog holds stays too, such as text typed into the credential dialog. Clean-up on drop does not run either: the folder scan of the Open dialog is stopped by the drop of `InitFlow`. Read in code; only the git prompt dialogs were observed. Fix: take the initial focus and `busy` without building elements, or hold weak entities in the handlers.
- From the M3 review (older than M3): a git prompt still queued behind another one is shown although its job was cancelled or ended; answering does nothing (`workspace.rs`, `advance_prompts`).

## From the M4 planning
- ↑/↓ in Changes move the selection without scrolling it into view (`changes_view.rs`, `step_selection`). Older behaviour, kept: scrolling would be a visible change. Fix: `scroll_to_item` with `Nearest` after M4.S6.
- U7: endless animations redraw at the display rate. A cap (`with_max_fps`) visibly changes the motion: product decision.

## From M4
- F9 (from M4.S11, older than M4): in Changes the side-by-side diff does not fill its pane: at 1200x800 both halves are about 165 px wide and about 320 px on the right stay empty. Cause, read in code: `render` in `changes_view.rs` takes a fixed 560 px off the window width instead of the space the sidebar and the files column really take, and `split_width` uses the result as the row width. Fix: pass the pane's real width. It changes the look, so it is not part of this mission (AC-7).

## From the M5 planning
- `stash_then_checkout` is git policy and would fit `git-core`, made generic over the closure's return type, with its two tests (audit A14, optional). No AC needs it.

## From M5
- F10 (from M5.S18, older than M4): after an outside edit the thumb of the Changes diff scrollbar is usually not drawn until the mouse moves over the diff. Likely cause, read in code, not reproduced in a test: `Scrollbar::render` in `crates/ui/src/components/scrollbar.rs` takes the scroll range of the previous layout and asks for one more frame only while the viewport is still empty (`retried`), so a diff whose length changed later keeps the old thumb until the next redraw. Fix: ask for one more frame when the range changed in the layout. It touches every scrollbar, and no AC needs it.
