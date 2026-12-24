<!-- Audit of 2026-12-24 on develop v0.6.1 + the branch-merged fix. Line numbers drift: search by symbol. -->
WARN — architecture: 0 critical, 4 major, 10 minor. The structure underneath is sound; the size problem is mostly inline tests plus a few files that each hold several separable units.

I read the code only. I built and ran nothing. Sizes are approximate, and the visibility counts come from a textual scan, so the compiler has the last word.

## Test share of the large files

| File | Total | Tests | Production |
|---|---|---|---|
| `repo_view.rs` | 11338 | 2505 (8833–end) | ~8830 |
| `history_view.rs` | 6864 | 1910 (4954–end) | ~4950 |
| `changes_view.rs` | 4371 | 1204 (3167–end) | ~3170 |
| `project_session.rs` | 4088 | 1884 (2204–end) | ~2200 |
| `sidebar.rs` | 4026 | 1967 (2059–end) | ~2060 |
| `conflict_editor.rs` | 3536 | 629 (2907–end) | ~2910 |
| `welcome.rs` | 3531 | 877 (2654–end) | ~2650 |

About 11k of the 37.7k lines are tests.

## Rules for the unattended run

- **Clean base first.** The tree has uncommitted work in `worktree_dialog.rs`, `git-core/src/branch_log.rs`, `git-core/src/lib.rs` and `git-core/tests/branch_calls.rs`. Land it before step 1.
- **Module form.** Keep `foo.rs` and add `foo/bar.rs`. Existing `crate::foo::X` paths then survive through re-exports.
- **Visibility.** A child module can read its parent's private fields, so `RepositoryView`'s 106 fields stay private.
  - Methods that the parent, siblings or `tests` call need `pub(super)`, not `pub(crate)`.
  - Moved structs that the parent builds or reads need `pub(super)` fields.
- **Import trap.** `tests` uses `use super::*`, so a split can leave a parent import used only by tests. That fails clippy with `-D warnings`. Move the import into the tests file; do not add `allow`.
- **One submodule per commit.** Never mix a move with a logic change.
- **Gate.** Use the full command list from `CLAUDE.md`. Also save `cargo test -p app -- --list` before the run and compare it after each step. For pure moves, review with `git diff --color-moved=dimmed-zebra`.
- **Platforms.** I found no OS-gated production code in these seven files, so a Linux run is representative for the splits. CI also covers Windows and macOS, so run it before merging.

## Ranked items

**1. Move inline tests into `<module>/tests.rs`** (major, high confidence)
- **Where:** the seven ranges above.
- **Target:** `#[cfg(test)] mod tests;` in each file. Module paths and test names do not change.
- **Order:** first, because it shrinks every later diff. One commit per file.
- **Risk:** very low. Removing one indent level makes rustfmt reflow code. Check that multi-line string literals keep their content.
- **Size:** ~11k lines moved, no logic.
- **Verify:** the test list is identical and the pass count is the same.

**2. Share the diff row renderer** (major, high confidence; I read both copies)
- **Where:** `repo_view.rs:8359–8687` and `changes_view.rs:45–47, 2973–3165`.
- **Problem:** `diff_note`, `diff_width`, `split_width`, `diff_gutter`, `diff_marker` and `split_gutter` have the same bodies. `split_row`, `split_content` and the text painter are near copies.
- **Target:** `crates/app/src/diff_rows.rs`. It belongs in `app`, not `ui`, because it depends on `diff_model` and `syntax`.
- **Differences to keep as parameters:**
  - The row id prefix is `split-row-` in one and `changes-split-row-` in the other. Only the first has a debug selector.
  - A missing half is painted with `pattern_slash(colors.active, 1., 5.)` in details and with `colors.hover` in Changes.
- **Text painter:** `styled_diff_text` with empty spans can replace `emphasized_text`. They differ only when an emphasis range is not on a char boundary, so add a test with multi-byte text.
- **Leave in `ChangesView`:** `render_unified_rows` (2227–2407), which owns hunk staging and line picking.
- **Risk:** low to medium. **Size:** ~330 lines moved, ~190 deleted.
- **Verify:** the existing side-by-side test, plus screenshots of unified and split diffs in both panes, before and after.

**3. Split `sidebar.rs` into three units** (major, high confidence)
- **Target:**
  - `sidebar/menu.rs`: 219–659, the menu model.
  - `sidebar/tree.rs`: 661–1526, the node builder and natural tag sort.
  - `sidebar/worktree_panel.rs`: 1528–2057, the panel model and element.
  - `sidebar.rs` keeps `Section`, `Expansion`, `SidebarExtras`, its reader, `commit_for` and the re-exports.
- **Why it is cheap:** nothing else in the file's production code uses the panel block. The external consumers are few.
- **Order:** after 1. **Risk:** low. **Size:** ~1800 lines moved.
- **Verify:** the sidebar tests are mostly pure and cover all three units.

**4. Extract the pure model from `conflict_editor.rs`** (minor, high confidence)
- **Where:** 51–788, already marked "pure model" in the source. It holds row alignment, result lines, `Whole`, `SaveState` and `TextState`.
- **Target:** `conflict_editor/model.rs`, with its tests in `conflict_editor/model/tests.rs`.
- **Watch:** `TextState::box_style` (780) returns theme colours. Move it to the view as a free function so the model has no `ui` types.
- **Risk:** low. **Size:** ~740 lines plus ~600 lines of tests.
- **Verify:** the tests in this file target the model, so they are a strong check.

**5. Consolidate test fixtures in `test_support.rs`** (minor, high confidence)
- **Problem:**
  - 26 `Command::new("git")` call sites sit in test code outside `test_support.rs`, across 13 files.
  - `AppSettings { path: None, … }` is written out about 14 times.
  - Several modules repeat the same window-opening block (`repo_view.rs:9139`, `changes_view.rs:3387`, `history_view.rs:6041`).
- **Target:** `run_git(dir, args) -> String`, `commit_file(dir, file, message) -> String` (hash), `commit_at(..)`, `set_settings(cx, Settings)` and `open_test_window(cx, size, build)`.
- **Traps:**
  - Do not swap local helpers for `TempRepo::commit`. It runs `add -A`; most local ones add a single file.
  - `welcome_activity.rs:923` and `commit_at` (`repo_view.rs:10259`) set the author email or date on purpose.
- **Order:** after 1, before 6–10. **Risk:** low, test code only. **Size:** ~300–400 lines removed.

**6. Split `repo_view.rs` along its clusters** (major, high confidence)

Do these as separate commits in this order. "Entry points" is the number of methods called from other clusters, so roughly how many need `pub(super)`.

| Step | Target | Lines | Entry points |
|---|---|---|---|
| 6a | `repo_view/layout.rs`: toolbar and dock geometry | 126–450 | free functions |
| 6b | `repo_view/hosting.rs`: PR badges and CI, already its own `impl` | 7202–7893 | 10 |
| 6c | `repo_view/details_dock.rs`: loading and rendering | 4760–4971, 6160–7035 | 8 |
| 6d | `repo_view/network.rs`: jobs and background fetch | 691–732, 3763–4365 | 7 |
| 6e | `repo_view/watch.rs`: fingerprint, watcher, park and resume | 668–690, 747–827, 1289–1457, 1567–1927, 8282–8357 | 8 |
| 6f | `repo_view/ref_actions.rs`: checkout, dialogs, `run_repo_action*` | 860–925, 3185–3761 | 15 |
| 6g | `repo_view/sidebar_pane.rs`: node actions and rendering | 2251–2859, 5714–6158 | 8 |

- **Stays in `repo_view.rs`:** the struct, `new`, `Render`, the actions, the toolbar and the menus. That is about 3k lines.
- **Accounts (2861–3183):** leave until last. 11 of its methods are called from other clusters, so moving it gains little.
- **Re-exports:** `ParkState`, `TOOL_H`, `view_nav_row` and `ViewMode` are used outside this file.
- **Do not** regroup the 106 fields into sub-structs in this run. That changes borrow patterns and is not a move.
- **Order:** after 1, 2 and 5. **Risk:** low for 6a–6c, medium for 6d–6g.
- **Verify:** `start_watcher` checks `cfg!(test)` (line 1668), so the tests do not exercise the live watcher. After 6e, run the app, edit a file and commit from a terminal, and confirm the view refreshes.

**7. Split `history_view.rs`** (minor, high confidence)
- **Target:**
  - `history_view/columns.rs`: badge fitting and column geometry, 90–127 and 187–665.
  - `history_view/row_menu.rs`: 1014–1335.
  - `history_view/render.rs`: 3156–4592 and the text helpers at 4660–4868.
- **Leave in place:** loading, paging, selection, filters and search (1337–3150). They share generation counters and the pending reveal, so splitting them hides the ordering rules.
- **Watch:** `PAGE`, `SEARCH_DEBOUNCE`, `CLOCK_INTERVAL` and `STARTER_GITIGNORE` sit among the geometry constants but belong to the parent. `fit_width` is used outside the file.
- **Risk:** low. **Size:** ~2400 lines moved.
- **Verify:** badge, column and row-menu tests, then a visual check of the history list.

**8. One module for the folder picker and Locate** (minor, high confidence)
- **Problem:**
  - `open_dialog.rs:60–83` has the shared `pick_folder` and `Browse`.
  - `welcome.rs:1529–1534, 1700–1720`, `welcome.rs:789–813` and `worktree_dialog.rs:1524–1538` reimplement it.
  - The "picker failed" toast is written out in `open_dialog.rs:308`, `clone_dialog.rs:548` and `welcome.rs:1746, 2519`, although `new_project_dialog::picker_failed` exists.
  - The three Locate error toasts are duplicated in `welcome.rs:853–885` and `project_session.rs:1882–1917`.
- **Target:** `folder_picker.rs` with `pick_folder(prompt, cx)`, `Browse`, `picker_failed`, `LocateOutcome`, `locate_outcome` and one function that shows the Locate error toast.
- **Keep:** each caller's prompt text, and the worktree dialog's own error key (`worktrees.dialog.picker_error`).
- **Order:** before 9 and 10. **Risk:** low. **Size:** ~120 lines removed.
- **Verify:** the Locate tests. The native picker is not covered, so open it once from Welcome, Clone and Add worktree.

**9. Split `welcome.rs`** (minor, high confidence)
- **Target:** `welcome/init_dialog.rs` (1506–1928) and `welcome/recent_row.rs` (2033–2457, row rendering and row menu).
- **Do not merge** `InitDialog` with `OpenRepoDialog`. They look alike but differ in `touched`, error-border rules, repository scanning and close ownership. `InitFlow` already holds the shared part.
- **Order:** after 8. **Risk:** low. **Size:** ~850 lines moved.

**10. Split `project_session.rs`** (minor, high confidence)
- **Target:** `project_session/bulk.rs` (1202–1473) and `project_session/folder.rs` (1609–1957: add, rescan, found, locate).
- **Leave in place:** switching, eviction and chrome pushing (194–860). That is the core state machine.
- **Fix on the way:** the doc comment for `bulk_repo_done` is attached to `clear_failure` (1325–1329).
- **Order:** after 8. **Risk:** low to medium. **Size:** ~620 lines moved.
- **Verify:** the bulk, rescan and locate tests in this file.

**11. Move settings state out of `main.rs` and add one reader** (minor, high confidence)
- **Problem:** `main.rs:124–232` holds the settings global and its save queue. There are 44 `try_global` reads. Many repeat a default by hand, for example `diff_line_numbers … unwrap_or(true)` four times.
- **Target:** `app_settings.rs` with the global, `update_settings`, `flush_settings` and `read_settings(cx, |s| …)`, which falls back to `Settings::default()`. Re-export from the crate root so callers do not change.
- **Trap:** do not convert reads mechanically. At `repo_view.rs:7930`, a missing global gives `false`, while the default settings would give `true`. Convert only where the fallback equals the default.
- **Risk:** low for the move, medium for the conversions, so use two commits. **Size:** ~110 lines moved, ~25 reads simplified.
- **Verify:** `quitting_writes_the_change_a_background_save_did_not_finish`.

**12. One labelled-field helper** (minor, high confidence)
- **Problem:** `new_project_dialog.rs:635` (already shared by three other dialogs), `create_pr_dialog.rs:1191` and `ref_dialog.rs:1295` draw the same field.
- **Target:** `form_field.rs` in `app`, based on the first.
- **Keep:** `create_pr_dialog` drops empty help text, and `ref_dialog` accepts a missing control.
- **Exclude:** `worktree_dialog.rs:1473`. It aligns errors to the top and wraps them, so merging it changes the layout.
- **Risk:** low. **Size:** ~80 lines removed. **Verify:** screenshots of the three dialogs with an error showing.

**13. Move `changes_view.rs` rendering out** (minor, medium confidence)
- **Target:** `changes_view/render.rs` with 1365–1478 and 1595–2652.
- **Order:** after 2. **Risk:** low. **Size:** ~1170 lines moved.
- **Value:** modest, since it only separates drawing from staging logic. Skip it if the run is short on time.

**14. Small cleanups, one commit** (minor, high confidence)
- **Clock helper:** move `unix_now` from `history_view.rs:4870` to `format.rs`, and drop the forwarding wrapper at `hosting_status.rs:1291`. Unrelated modules import the history view only for a clock.
- **Duplicate:** `pr_logic.rs:341` `git_text` equals `error_dialog.rs:105` `raw_output`; keep one. Leave `git_cause` and `git_message`, which select lines differently.
- **Test-only code:** `updater.rs:242` `verify` and `repo_view.rs:1950` `worktrees_model` are called only from tests. Replace `allow(dead_code)` with `#[cfg(test)]`.
- **Stray comment:** `repo_view.rs:698` describes `NetworkEvent` but sits on `JobMeta`.
- **Optional, separate commit:** `stash_then_checkout` (`repo_view.rs:866`) is git policy and fits `git-core`, made generic over the closure's return type. Its two tests move with it.

## Leave alone

- **`accounts.rs`, `settings.rs`, `clone_dialog.rs`, `settings_ui/account_dialog.rs`, `ref_dialog.rs`, `updater.rs`:** long, but each has one responsibility. `accounts.rs` and `settings.rs` are also about 45% tests.
- **`hosting_status.rs`:** at most, move the popover (1295–1483) out. Not worth a step now.
- **`crates/ui`:** I found no refactor worth an unattended step. `examples/gallery.rs` is a flat showcase. The unused spacing constants in `metrics.rs` look like design tokens.
- **Dialog lifecycle (`notify_host`, `close`, `layer_gone`):** repeated in many dialogs, but each copy is a few lines. Some differ on purpose: the credential and host-key versions also answer the waiting caller, and `create_pr_dialog` holds a weak host. A shared trait costs more than it saves.
- **Background-task boilerplate:** the generation checks look alike but drop, defer or rerun differently. The clone and network polling loops share a shape, not a result policy.
- **`app_menu::Entry::Submenu`:** never built in production, but documented as reserved and handled by both renderers.

## Suggested order

1 → 5 → 2 → 3 → 4 → 14 → 8 → 6a–6c → 7 → 9 → 10 → 12 → 11 → 6d–6g → 13

Stopping after 6c still leaves a coherent result. Steps 6d–6g need the most careful review.

### Other lenses
- performance: `history_view.rs:3582` clones the whole `Settings` (recents, accounts, projects) every time visible rows are rendered.
- product: the empty half of a side-by-side diff is hatched in commit details but a flat colour in Local changes. Item 2 keeps this; decide separately whether it is intended.
