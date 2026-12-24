<!-- Audit of 2026-12-24 on develop v0.6.1 + the branch-merged fix. Line numbers drift: search by symbol. -->
Audit complete: 12 findings, with #1 far ahead of the rest. I made no edits, builds or git state changes in the repo. Runtime evidence for #1 came from a throwaway `/tmp` repo (deleted) and a 20 s read of process counters from the GitWarp 0.6.1 already running here. A plugin hook blocked my first probe because it disabled commit signing; I reran it without a commit.

All `file:line` references are under `crates/app/src/`. Sizes: S < 40 lines, M ≈ 40–150, L more.

## Findings, ranked by impact/effort

**1. The file watcher triggers itself, so an idle repository runs git forever (Linux). CONFIRMED. S**
- **Where:** `repo_watch.rs:662-676` (`signal_of`) classifies paths and ignores `event.kind`.
- **Cause:**
  - notify 8.2.2 subscribes to `IN_OPEN` (`inotify.rs:427-434`), and the debouncer passes `Access` events through (`lib.rs:333-340`).
  - In my probe, one `git status` with `GIT_OPTIONAL_LOCKS=0` opened `.git/HEAD`, `.git/config`, `.git/index`, tracked files and work-tree folders.
  - `for-each-ref` also opened `.git/refs/**`.
- **Scenario:** each read signals HEAD, CONFIG, INDEX, REFS and WORKTREE_FILES. `flush_watch` (`repo_view.rs:1829`) then runs status, fingerprint and sidebar reads, which open those files again. CONFIG also reaches `hosting_sync`, so pull requests can be re-requested about every 60 s. Nothing checks whether the window is active.
- **Runtime:** the running app spawned 726 direct children in 20 s and used about 4.8 CPU-seconds, roughly 24% of one core. This fits the loop but is not a controlled measurement, because cargo and other tools were reading files at the same time.
- **Fix:** skip `EventKind::Access(_)` except `Close(Write)`. Keep `need_rescan` handling.
- **Risk:** low. The loop may be hiding real gaps such as #11, so land that soon after.
- **Test:**
  - Unit: `Access(Open)` on `.git/index` gives `None`; `Close(Write)` and `Modify` still give INDEX.
  - Real watcher (Linux): start, drain, run `git status` and `for-each-ref`, expect no signal for 2 s.

**2. Quiet status refreshes pile up and can starve. CONFIRMED by code. S–M**
- **Where:** `changes_view.rs:451-500`, called from `repo_view.rs:1857-1895`. `WorktreesModel::reload` (`worktrees_model.rs:309`) and `start_sidebar` (`repo_view.rs:4697`) have the same shape.
- **Scenario:** `git status` takes 5 s while a build writes files.
  - WORKTREE_FILES starts a new read every second; INDEX has no throttle at all.
  - Every new read bumps `generation`, so every older answer is discarded.
  - About five reads overlap, and the list does not update until the writes stop.
- **Fix:** allow one quiet read in flight plus a "run again" flag. Apply the finished answer, then rerun. Non-quiet refreshes keep superseding.
- **Risk:** medium-low. An in-app mutation must still invalidate a read that started before it.
- **Test:** call `refresh_quiet` five times before parking; expect at most two reads and the final state shown.

**3. A second GitWarp process overwrites settings, including accounts and projects. CONFIRMED. M–L**
- **Where:** `main.rs:293-300` loads once; `main.rs:152-210` and `settings.rs:904` rewrite the whole file. There is no single-instance guard.
- **Scenario:** A is open. B adds an account or project. A then resizes its sidebar and writes its old copy, so B's record is gone and its keychain secret is orphaned.
- **Related:**
  - `finish_save` (`main.rs:190`) drops a failed save. `flush_settings` then sees nothing pending, so quitting does not retry (CONFIRMED).
  - A queued older snapshot could take the `SAVING` lock after the quit flush and win (PLAUSIBLE, very narrow).
- **Fix:** keep the last loaded/saved JSON as a baseline. Under a `File::lock` (already used in `accounts.rs`), re-read the file and apply only what changed. Merge accounts, projects and recent by id or path. Add a save sequence number, and stay dirty on failure.
- **Risk:** medium, because deletions must survive the merge.
- **Test:** two stores on one temp path. Cover B adds an account then A changes width (both kept), a deletion is kept, and a failed save is retried on flush.

**4. A stalled background fetch freezes outside-change detection. CONFIRMED (no deadline); askpass popup PLAUSIBLE. S–M**
- **Where:** `repo_view.rs:3786-3880` passes a fresh `CancelToken` that nobody holds. `run_streaming_inner` in git-core has no deadline.
- **Scenario:** a VPN drops mid-fetch and git hangs. `background_fetch_running` stays true, so `flush_watch` holds every signal, `check_external_changes` skips, later fetches stop, bulk runs skip the repository and the view cannot be evicted.
- **Related:** without accounts, non-interactive jobs set only `GIT_TERMINAL_PROMPT=0` (`network_service.rs:400-414`). An inherited `SSH_ASKPASS` such as ksshaskpass can still pop a dialog.
- **Fix:** keep the token and cancel after a generous deadline. Set `SSH_ASKPASS_REQUIRE=never` and neutralise inherited askpass for non-interactive jobs.
- **Risk:** medium. A slow but healthy large fetch must not be cut, so prefer a no-progress deadline. Killing git may still wait on a transport child that holds stderr.
- **Test:** a fake git that sleeps; advance the clock, then expect the flag cleared and the held signal flushed. Add an environment test for `context(false)`.

**5. A check deferred during a job is lost when the job changes nothing. CONFIRMED. S**
- **Where:** `resume` (`repo_view.rs:~1428`) sets `check_wanted`, relying on the job to re-baseline. That does not happen for an unchanged background fetch (`~3868`), a failed network job (`poll_network` `Err`) or a failed ref action (`run_repo_action_with` `Err`).
- **Scenario:** a fetch starts in A, you switch to B, commit in A from a terminal, then return before the fetch ends. A's History stays stale until the next focus or ref event, because the watcher was off while parked.
- **Fix:** one `job_finished` helper that retries the flush and consumes `check_wanted`, as `set_bulk_running` already does.
- **Risk:** low.
- **Test:** park, commit externally, resume with the fetch flag set, finish with `changed=false`; expect the new commit.

**6. The SSH trusted-host cache uses different keys for read and write. CONFIRMED. S**
- **Where:** `network_ops.rs:336-341` looks up `target.host`; lines 346, 366 and 383 insert `host_argument` (`[host]:port` for non-22 ports).
- **Scenario:** a remote on port 2222 re-runs `ssh-keyscan` (timeout up to 10 s) on every foreground job. Once `host:22` is trusted, `host:2222` skips the preflight, so the host-key dialog never appears.
- **Fix:** use `host_argument(&target)` in the lookup.
- **Risk:** very low.
- **Test:** extract the lookup; ports 22 and 2222 must be independent, and 2222 must hit after its own insert.

**7. A failed update download is not retried for 24 h, and a stalled one never ends. CONFIRMED. S**
- **Where:** `update_check.rs` sets `last_success` before staging, and `to_stage.take()` drops the work on error. `forge/src/api/releases.rs:101` sets `timeout_global(None)` with no body timeout.
- **Scenario:** a network blip means no staged update until tomorrow. A dead connection blocks the update loop and one worker for the session; on the manual path `MANUAL_BUSY` also stays set.
- **Fix:** keep `to_stage` and retry after `RETRY_AFTER_FAILURE`. Add a receive or idle timeout, after checking ureq's semantics.
- **Risk:** low.
- **Test:** a pure retry-decision test, plus a stub server that stalls mid-body.

**8. Quitting runs update work on the UI thread before saving settings. CONFIRMED. S**
- **Where:** `main.rs:511-515` calls `apply_on_quit` before `flush_settings`. `updater.rs` `apply_newest_staged` hashes the file in `find_staged`, hashes it again in `reverify`, then copies it.
- **Scenario:** with an update staged, quit stalls for two hashes and a copy. If the session manager kills the app then, the last settings change is lost.
- **Fix:** flush settings first. Optionally drop the first hash on this path, keeping the check right before applying.
- **Risk:** very low for the reorder.
- **Test:** extract the quit sequence with an injected updater; settings must be on disk when it runs.

**9. Git prompts can open in the wrong window, and polling never stops. CONFIRMED. M**
- **Where:** `workspace.rs:170-220`. Every window polls one shared queue every 120 ms, and the first to poll takes the prompt. `WATCH_POLL` (`repo_view.rs:751`) adds a 250 ms poll per active view.
- **Scenario:** you push in window 2 and the password dialog opens in window 1 behind it, so the push looks hung for up to 10 minutes. Idle cost is about 12 main-thread wakeups per second for one window.
- **Fix:** tag jobs with their window and route prompts there, falling back to the active window. Poll only while an interactive job runs (clone and submodule jobs included).
- **Risk:** medium. A missed job type would never show its prompt.
- **Test:** two test windows, a prompt tagged for the second, polled from the first; only the second shows it.

**10. Resume and focus start duplicate reloads. CONFIRMED. S–M**
- **Where:** `resume` (`repo_view.rs:1418-1447`) and `on_window_activated` (`1287-1307`).
- **Scenario:** resume starts a fingerprint check plus worktree, sidebar and status reads. If the check finds a change, `after_ref_change_with` starts them again. `WorktreesModel::load` also runs `git status` in every worktree one after another, even with that page hidden.
- **Fix:** run the check first, then only what it did not cover. #2's coalescing removes most of the cost.
- **Risk:** low-medium. The sidebar and switcher also read the worktree model, so do not gate it on the page alone.
- **Test:** count reads for one resume after an external commit.

**11. Git folders created after the watcher starts are never watched. CONFIRMED. S–M**
- **Where:** `watch_plan_impl` (`repo_watch.rs:329-356`) skips missing paths. `new_top_level_dirs` handles only work-tree folders.
- **Scenario:** a repository has no linked worktrees at start. The first `git worktree add` is seen, but a second one on an existing branch, or a checkout inside the first, is not. `logs/refs` and `modules` have the same gap.
- **Fix:** when a planned git folder appears, add its watch through the existing new-folder thread and emit its kind.
- **Risk:** low.
- **Test:** real watcher: add one worktree, drain, add another on an existing branch, expect WORKTREES.

**12. Quick create checks the disk while rendering. CONFIRMED (blocking impact PLAUSIBLE). S**
- **Where:** `worktrees_view.rs:437` → `preview_path` → `path.exists()` (`worktrees_model.rs:280-286`), repeated for `-2`, `-3` and so on.
- **Scenario:** if the worktree base is on a stalled network mount, each redraw with text in the field blocks the UI.
- **Fix:** compute the preview off-thread when the text or settings change, with a generation check.
- **Risk:** low.
- **Test:** the preview updates after parking, and a stale answer is ignored.

**Suggested order:** 1, 6, 8, 5, 2, 11, 4, 7, 10, 12, then 9 and 3, which need the most design care.

## Checked and sound
- **MCP:** there is no MCP integration in `crates/`, so nothing to audit.
- **Watcher lifecycle:** starts off-thread, stale starts are dropped by generation, the helper thread holds only a `Weak`, and the poll loop ends when its senders go. Reduced mode handles the watch limit.
- **Park and evict:** parking stops the watcher, fetch and CI timers. Live views are capped at 8, and busy or draft views are kept.
- **Settings within one process:** temp file, fsync and rename; saves are coalesced; a broken file is backed up.
- **Accounts:** refresh is single-flight across threads and processes, rotated tokens survive a failed keychain write, and tokens are not logged.
- **Askpass:** loopback only, random token, bounded input and connections, job entries removed on drop.
- **Hosting status:** in-flight dedupe, stale-target checks, a request budget and 4 parallel calls. The CI timer stops when inactive or nothing is pending.
- **Public-repository checks:** each is claimed once, with a 60 s retry.
- **Bulk runs and project status:** at most 4 at a time, generation checks, cancelled jobs drained, cancel on window close.
- **Updater trust:** signature and hash are checked again before applying, downgrades are refused, and replacement is by rename.
- **Telemetry:** gated on every event, with home path, host and user scrubbed.
- **Startup:** keychain, project folder probes and the staged-update scan run off-thread. `Git::resolve` blocks before the window by design, with a probe timeout.
- **Panics:** I found none on reachable input in the scoped files. `main.rs:548` still panics if the first window cannot open.
