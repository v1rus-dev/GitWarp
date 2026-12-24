<!-- Audit of 2026-12-24 on develop v0.6.1 + the branch-merged fix. Line numbers drift: search by symbol. -->
**WARN: performance: 1 critical by the lens rule (small in practice), 6 major, 5 minor. The history and diff rows are already virtualised. The avoidable cost is everything around them being rebuilt on every frame.**

Everything below was verified by reading the code and its callers. I ran nothing, so any millisecond figure or phrase like "likely" is an estimate. Get a baseline from a release build first.

## Why per-frame cost matters here
- **No view is cached.** `.cached(` does not appear anywhere in `crates`. gpui-pre 0.3.10 only reuses views embedded with `.cached(style)` (`view.rs`, `prepaint_view`).
- **So every notify redraws the whole `RepositoryView`.** That means toolbar, sidebar tree, heatmap, details and status bar. Row hover, scrolling, typing and each animation frame all trigger it.

## Findings, ranked by impact/effort

**1. Changes file lists are not virtualised (major, high confidence)**
- **Where:** `changes_view.rs:1788-2003` (`render_group`)
- **What happens:** each frame builds every file's `FileRow`, one or two `Button`s, tooltips, closures and two `key_cap` lookups. `FileRow` also fits and shapes its path in a canvas (`file_row.rs`). Each keystroke in the commit message triggers this (`:292`).
- **Input size:** status uses `--untracked-files=all` (`git-core/src/status.rs:151`), so one un-ignored build folder gives thousands of rows.
- **Fix:** use `uniform_list` for each group and compute the tooltip and key-cap strings once per group. Wrap rows in a gutter `div`, because `FileRow` has 6px margins (see the note at `history_view.rs:3656`).
- **Risk:** medium. Off-screen row buttons leave the Tab order, and conflict-menu anchors exist only for rendered rows.
- **Size:** about 100-150 lines.
- **Proof:**
  - New gpui test with 2,000 untracked files: row 0 has `debug_bounds`, row 1,999 does not until scrolled to.
  - Existing `space_stages…`, `loads_the_status…` and conflict tests.

**2. Commit details file list is not virtualised (major, high)**
- **Where:** `repo_view.rs:6716-6805`
- **What happens:** same pattern as finding 1, but on the default History screen. With a large commit selected, hovering or scrolling History rebuilds all its file rows.
- **Input size:** 1,000+ files is normal for vendoring, formatting or merge commits.
- **Fix:** `uniform_list` with a `UniformListScrollHandle`. Change `files_scroll.scroll_to_item` (`:4851`) to the `Nearest` strategy.
- **Risk:** low.
- **Size:** about 50 lines.
- **Proof:** existing `the_file_list_selects_files_and_answers_arrow_keys`, plus a 1,000-file test like the one in finding 1.

**3. Sidebar tree is rebuilt and fully laid out every frame (major, high)**
- **Where:** `repo_view.rs:5822-5876`, `:6106`; `sidebar.rs:810-1140`; `ui/.../tree.rs:639`
- **What happens each frame:**
  - Refs are filtered and sorted, with `to_lowercase` inside the comparators, and new key and label strings are allocated.
  - Remote branches are collected and sorted even when the remote is collapsed (`sidebar.rs:955-985`).
  - `Tree` then builds every visible row, on-screen or not.
- **Input size:** sections auto-collapse only above 200 direct children, and local folders open by default. 300-800 rows is realistic.
- **Fix, step A:** memoise the nodes on `meta_version`, a sidebar-extras generation, the `hosting_view` pointer, filter, expansion, selection and remote displays. Skip the sort for collapsed remotes.
- **Fix, step B:** move the tree into its own entity embedded with `.cached(full size)`, so History activity no longer touches it.
- **Avoid:** `uniform_list` here. Section rows have an extra top margin, and horizontal scroll width depends on the widest row.
- **Risk:** A is low to medium (a missed key shows stale rows). B is medium.
- **Size:** A about 80 lines, B about 250.
- **Proof:**
  - The existing `sidebar.rs` tests.
  - A build counter showing that hovering History causes no rebuild.
  - An invalidation test for each key.

**4. Superseded detail and diff reads are never cancelled (major, high on mechanism, medium on impact)**
- **Where:** `repo_view.rs:4808-4816`, `:4904-4914`; `changes_view.rs:699`, `:728`
- **What happens:** tasks are `.detach()`ed and stale answers are only discarded on arrival. Holding ↓ in History queues several git processes per commit, and the final selection waits behind them. This is worst where process start is slow, such as Windows.
- **Fix:** keep the `Task` in a field (`details_task`, `diff_task`) so a new selection drops work that has not started. Keep the generation checks.
- **Risk:** low. A git process already running still finishes.
- **Size:** about 20 lines.
- **Proof:** select 20 commits without parking, then assert that only the last loads and count the reads started.

**5. Tree-sitter queries are recompiled for every file (major, high on mechanism)**
- **Where:** `syntax.rs:114`, `LanguageKind::config`
- **What happens:** each uncached diff builds a new `HighlightConfiguration`. It runs off the UI thread, but the diff is not shown until it finishes (`details.rs`, `read_diff`).
- **Fix:** one static `OnceLock<Option<HighlightConfiguration>>` per language, and pass `&config` to `highlight_text`.
- **Risk:** low.
- **Size:** about 25 lines.
- **Proof:** existing syntax tests, plus timing `config()` against `highlight_text` for Rust, TypeScript and C++.

**6. "Create tag" runs `git remote` on the UI thread (critical by the lens rule, high)**
- **Where:** `repo_view.rs:3273-3279`
- **What happens:** opening the dialog calls `Repo::open` and then spawns `git remote` synchronously. It happens once per open, so the effect is a short hitch.
- **Fix:** use the already loaded `sidebar_extras.remotes` with the same rule (`origin`, else the first). `network_hints` already does this. Read in the background only when extras are missing.
- **Risk:** low. The list can be as old as the last sidebar refresh.
- **Size:** about 12 lines.
- **Proof:** unit test of the rule against `default_remote`, plus the existing dialog tests.

**7. Endless animations redraw the whole window (major, high on mechanism)**
- **Where:** `pull_request.rs:220`, `spinner.rs:36`, `skeleton.rs:47`, `heatmap.rs:486`
- **What happens:** each requests a frame continuously, which notifies its view. One visible commit with a running CI check redraws everything at display rate until CI ends, and fires the History observers each time (`repo_view.rs:1004`, `activity_strip.rs:142`). While a large repository is being counted, up to about 370 heatmap cells shimmer at once.
- **Fix:** do findings 1, 2, 3 and 8 first, since they make each frame cheap. `with_max_fps` would cut it further but visibly changes the motion, so it needs a product decision.
- **Size:** no separate change, or about 5 lines for the cap.
- **Proof:** idle CPU and frame time with one running CI glyph, before and after.

**8. Activity heatmap rebuilds about 370 interactive cells every frame (major, medium)**
- **Where:** `heatmap.rs:462-535`, `activity_strip.rs:142`
- **What happens:** the strip is on and expanded by default. Every cell gets an id, a hover style and up to two handlers. The strip is also notified on every History notify, although it only uses the day filter and its count.
- **Fix:**
  - Notify the strip only when the filter or its count changes.
  - Put the fixed-size grid in its own cached entity.
  - Replace `window.refresh()` on cell hover (`:513`) with a notify of that entity, because `refresh` bypasses all view caches.
- **Risk:** medium, around tooltip, focus ring and scroll pinning.
- **Size:** about 100 lines.
- **Proof:** existing `the_activity_strip_*`, `the_activity_grid_opens…` and `escape_after_a_keyboard_pick…` tests, plus a render counter.

**9. Commit reachability is computed on the UI thread (minor, high on mechanism)**
- **Where:** `repo_view.rs:7303`, `history_view.rs:2287`, `hosting_status.rs:171`
- **What happens:** it builds a map of all loaded commits, clones each parent list and walks the graph. It reruns whenever the loaded count has changed, so possibly several times during a load. It applies only with a hosting target and CI status on.
- **Input size:** likely tens of milliseconds at 100k commits.
- **Fix:** first borrow the parents instead of cloning them. If it still shows up, move it to the background using the `Arc<CommitInfo>` snapshot from `loaded_commits()`, with a generation check.
- **Risk:** low for the first step, medium for the second (CI requests start slightly later).
- **Size:** about 10, then about 40 lines.
- **Proof:** existing `hosting_status` tests, plus a timing on 100k synthetic commits.

**10. Change counters are recomputed every frame (minor, high)**
- **Where:** `repo_view.rs:5779`, `changes_view.rs:2937`
- **What happens:** a `HashMap` of all changed paths is built on every frame while the sidebar is open, in every view.
- **Fix:** store `ChangeCounts` when the status is set. Keep returning empty counts while loading or failed, as now.
- **Risk:** low.
- **Size:** about 20 lines.
- **Proof:** existing `change_counts_*` and `the_changes_row_counts_the_changed_paths`.

**11. Full `Settings` clone per history render (minor, high)**
- **Where:** `history_view.rs:3581-3584`
- **What happens:** it copies recents, projects, accounts and several maps to read three small values. Related: `account_settings` (`repo_view.rs:2902`) clones the accounts several times per frame.
- **Fix:** copy only `graph_colored`, `graph_line_width` and `date_format`. Let `account_settings` return borrows where possible.
- **Risk:** very low.
- **Size:** about 10 lines, plus about 30 for accounts.
- **Proof:** compiler and existing tests.

**12. Selection restore rescans all rows on every page (minor, high)**
- **Where:** `history_view.rs:1689-1694`
- **What happens:** during a reload, each 2,000-row page searches from row 0 for the kept commit. At 100k rows that is up to about 2.5M comparisons in total, when the commit is deep or gone.
- **Fix:** search `self.items[start..]` and add `start`. Earlier pages were already checked.
- **Risk:** very low.
- **Size:** about 3 lines.
- **Proof:** new test that reloads with the selection on page 2 and with a removed commit.

**Suggested order:** 6, 12, 11, 10, 5 and 4 (small and safe), then 2 and 1, then 3A. Measure again before 3B, 8 and 9.

## Checked and already fine
- **History rows:** virtualised. Ref badges are built once per refs read, badge widths are cached, and graph geometry is rebuilt per page rather than per frame.
- **History search:** debounced, runs in the background and scans only new rows.
- **Diff panes:** all diff and conflict lists use `uniform_list`. Parsing, row building and highlighting run off the UI thread.
- **Highlight cache:** capped at 64 entries and cleared when a view is parked. It evicts an arbitrary entry, not the oldest as its comment says.
- **Conflict editor:** both lists are virtualised, and typing rebuilds only the edited region. The per-frame line count is linear but cheap.
- **Avatars:** initials and a hash colour only, with no image loading or cache.
- **Project session:** chrome pushes are coalesced, status refresh is debounced, and folder probes run in the background.
- **Settings saves:** written in the background and coalesced.
- **Refreshes:** the file watcher is throttled, equal statuses are dropped, and a HEAD-only change skips the history walk.
- **Per-row string clones in visible history and diff rows:** real, but limited to one screen of rows. Not worth a change without a profile.
