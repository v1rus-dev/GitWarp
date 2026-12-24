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

## M3 — design
Checked on 2026-12-24 in the current code, with git 2.56.1 and OpenSSH 10.6 in throwaway folders. All findings hold; S6 was done in M1.S8. All files are in `crates/app/src` unless named.

**Two kinds of reload (S2; steps S1, S2).** A *superseding* reload is what the code does today: bump the generation, start now, drop older answers. It stays for everything that follows an action in the app, a user's refresh or a new root, because a read that began before the action must not be shown. A *quiet* reload (watcher, focus, resume, outside change) coalesces: while any read is in flight it only sets "again"; the finished answer is applied, then one more read starts.
- The in-flight mark belongs to a generation: the late answer of a superseded read clears neither the mark nor "again" of the newer one. A superseding read clears "again", because it starts later than the request.
- Changes: `apply_status` ends the mark and "again" (its snapshot is newer). "Again" that comes due while `busy` waits; if the action then fails, `finish_action` and `finish_commit` start the quiet read, as no snapshot arrives.
- Worktrees: a repository change found outside coalesces; `operation_done`, `set_root`, failed operations and the page's own refresh supersede. So `after_ref_change_with` must know whether its cause was outside.
- Sidebar: a rerun must carry the `hosting_trigger` it was asked with; the first answer consumes the field.

**Checks for outside changes (S5; step S3).** A check asked for while a job runs is dropped by `CheckStart::Skip`, on the assumption that the job re-baselines. A job that changed nothing or failed does not. `Skip` records `check_wanted`, and one `job_finished` helper (retry the flush, consume `check_wanted` when active) replaces the scattered endings: background fetch, `poll_network`, `run_repo_action_with`, `set_bulk_running`. Call it after the result was handled, so a follow-up job or a re-baseline is already visible to the check. Checks have the starvation of S2 too (`check_generation` drops the older answer): one in flight, then one more.

**Resume and focus (S10; step S4).** Run the check first, then only what it did not reload: `after_ref_change_with` covers worktrees and sidebar, `decision.changes` covers the status. Keep "catch up owed" on the view, not in the closure: a discarded or repeated check must not lose it. When the check cannot run (a job is running, the fingerprint cannot be read, no git) start the catch-up reads at once. The worktree reload is not limited to its page: sidebar and switcher read the same model.

**Background fetch (S4; step S5).**
- Stall limit: a plain thread that waits with `recv_timeout` on a channel fed by the progress callback, cancels the token on timeout and ends when the job drops its sender. No GPUI timer, so it can be tested with a real slow git and a short injected limit.
- The limit is 10 minutes without any output. Measured: with one remote `fetch --all --progress` prints all the time (longest pause 0.1 s), but with two or more remotes git passes no `--progress` on, and prints nothing for a remote until it is done; fewer than 100 objects show no throughput either. A shorter limit would cut healthy downloads, and again on every later try.
- No prompts: in `git-core/src/network.rs`, `run_streaming_inner` gives a context that does not set `GIT_TERMINAL_PROMPT=1` an empty `GIT_ASKPASS`, an empty `SSH_ASKPASS` and `SSH_ASKPASS_REQUIRE=force`, before the context's own variables are laid over. So a job with accounts keeps our helper in `GIT_ASKPASS`. Measured with a locked key: this fails at once with and without a terminal; `SSH_ASKPASS_REQUIRE=never`, the audit's proposal, still waits on the terminal. The two tests in `network_service.rs` that pin the variables of `job_context` stay as they are.

**Updates (S7; step S6).** Keep `to_stage` after `UpdateError::Download` and try again after `RETRY_AFTER_FAILURE`; any other error drops it as today: a file that does not verify would otherwise be downloaded 96 times a day. A new check result replaces it and clears the wait. The decision is a pure function next to `check_due`.

**Settings, one process (S3 part, S8; step S7).** A failed save leaves the settings dirty, without a retry loop: the next change or the quit flush writes them. Every snapshot has a sequence number, compared under the save lock, so an older queued one never replaces a newer file. On quit the settings are flushed before the staged update is applied; the sequence is a function with the updater passed in. The double hash of a staged file on quit stays: once the settings are safe it only costs time.

**Settings, two processes (S3; step S8).** Three-way merge at save time, on settings parsed and normalised by the same code as `load`, never on raw JSON (raw keys would bring migrated legacy accounts back).
- *base* = what this process loaded or last saved; *ours* = the snapshot; *disk* = the file read again under `File::lock` on a lock file beside it. After a save base becomes ours, not the merged result: the running process does not adopt the other's changes, it only stops overwriting them.
- disk equal to base, or no file: write ours exactly as today. A broken file is backed up as in `load`, then ours is written.
- Otherwise start from disk. Plain values and `worktrees` fields: ours where it differs from base. `accounts` and `projects` by id, `recent` by path; `remote_accounts`, `keybindings`, `worktree_recency` by key; `dismissed_imports` as a set. Removed here: removed. Added here: added (projects in front, accounts at the end). Changed here: ours, field by field. Changed here but removed there: stays removed, because switching a tab already changes a project. `recent` is then sorted by `last_opened` and cut to its limit. `normalize` runs last.
- The lock wait is limited to 2 s (`try_lock` in a loop), as the quit flush runs on the UI thread; without the lock the save goes on with a warning.
- Tests build `AppSettings` literally in about 14 places: give it a constructor and change those places mechanically.

**Quick create (S12; step S9).** The path is computed in the background when the text, the entries or the worktree settings change, with a generation check. Until it is known the view shows the first candidate that is free among the listed worktrees, computed without the disk, so nothing blinks. `worktrees_view.rs` and `worktree_switcher.rs` hold different texts, so each keeps its own preview. `create` looks for the free path in its background task too; the "creating" toast follows it.

**Prompts (S9; step S10).** Every interactive job names its window: `CredentialPrompt` and `HostKeyRequest` carry an optional `WindowId`, taken from the registered job or from the asker. An interactive job is therefore always registered, with or without accounts. Job starts: `job_environment` (network jobs, submodules, `prepare_push` of the pull request dialog), `clone_dialog.rs`, `project_bulk::prepare`. `prepare_push` has no window at hand: the view remembers its own.
- One app-level task replaces the 120 ms polls. It sleeps until a prompt arrives: a small std-only channel (a queue plus a stored `Waker`, `std::future::poll_fn`). So no job type can be forgotten, which was the risk of "poll only while a job runs".
- Route: the job's window; if it is closed, the active workspace window, then any workspace window; with none, drop the prompt, which answers "cancel" at once.
- A window shows one credential and one host-key dialog at a time and queues the rest. A dialog that was dismissed is noticed only by polling `layer_gone`, so a window polls while a dialog of this kind is open and not otherwise.

**Watcher channel (S9; step S11).** The same channel replaces the 250 ms `WATCH_POLL`. The loop still ends when the watcher with its senders is gone.

## M3 — found work (S12)
Checked on 2026-12-24 in the current code.
- **F6 local disk errors (S12).** `io_error` in `forge/src/api/releases.rs` turns every I/O error of `Client::download` into `ApiError::Unreachable`, so a full disk looks like a network failure and M3.S6 downloads the whole file again every 15 minutes: the repetition its design avoids for files that do not verify.
  - Add one `ApiError` variant for a failure of the local file. Use it for `create_dir_all`, `File::create`, `write_all`, `flush` and `rename`. The body read in `fetch` and the thread start keep `Unreachable`: the first is the network, the second downloads nothing.
  - `stage_in` maps that variant to `UpdateError::Io` through a small pure function, everything else to `UpdateError::Download`. `after_stage_error` stays as it is.
  - Where `ApiError` is matched exhaustively, the new variant joins the "other" group; API calls never return it. Only log texts change.
  - `/dev/full` behind a `.part` symlink gives a real "no space left" on Linux: `File::create` follows the link, and the clean-up removes the link only.
- **F7 leaked dialogs.** Confirmed by reading GPUI 0.3.10: elements built outside a draw go to the thread-local `ELEMENT_ARENA`, which nothing clears. No AC needs a fix: see `followups.md`.

## M4 — design
Checked on 2026-12-24 in the current code and in the source of gpui-pre 0.3.10. All findings hold. U7 needs no step: the frame rate is a product decision, and S5–S9 make each frame cheap. AC-5 names the sidebar and the activity grid, so U3B and U8 are firm, not "if they pay off". Files are in `crates/app/src` unless named. Tests assert `debug_bounds`, build or read counters, never wall-clock time.

**Create tag (U6; step S1).** `ref_dialog_context` opens the repository and runs `git remote` on the UI thread. Take `default_remote_of(&extras.remotes)`, the same rule. An empty list gives `None`, not the `"origin"` of `default_remote_name`. While `sidebar_extras` is still `None`, read the remote in the background and open the dialog with the answer; a view that is gone or a repository that fails to open must not panic.

**Small per-frame work (U12, U11, U10; step S2).**
- `append` in `history_view.rs`: search the pending selection in `items[start..]` and add `start`. `start` is taken after the clear for `pending_rows`, so the first page of a reload is searched from 0.
- `render_rows`: copy the three values it uses, with the defaults of `Settings` when the global is missing. `account_settings`: return borrows where the callers allow; several need `cx` mutably afterwards and keep a clone, but none on the render path (`remote_displays`, `resolutions`).
- `ChangeCounts` is stored next to the status and set wherever `state` becomes `Loaded`. `status()` returns `None` unless `Loaded`; the counts stay empty in the same cases. All writes of `state` go through one place, so the two cannot drift.

**Superseded reads (U4; step S3).** Dropping a GPUI `Task` stops work that has not started; a running git process still ends by itself. Keep the task in a field instead of `detach()`: `details_task` and `diff_task` in `repo_view.rs`, `diff_task` in `changes_view.rs` (its two spawns, conflict and diff). A new selection replaces it; clearing the selection drops it; new details also drop the diff task. Generation checks stay.

**Highlighting (U5; step S4).** One `static` `OnceLock<Option<HighlightConfiguration>>` per language; `highlight_text` takes `&HighlightConfiguration`. A failed build is remembered too and still logs, once.

**File lists (U2, U1; steps S5, S6).** `uniform_list` lays an item out at a definite width and does not stretch it: wrap each `FileRow` in a `w_full` div, which carries the 6 px margins (see the note in `history_view.rs`, `render_rows`). All rows have `row_height`. Scrollbars become `Scrollbar::uniform`. Look and row ids stay.
- Details: the key context, focus, actions and mouse handler stay on the element around the list. `scroll_to_item` uses `ScrollStrategy::Nearest`. A new commit starts at the top only if it does today: check what happens to `files_scroll` first.
- Changes: compute `key_cap`, tooltips and labels once per group, not per row. The rows are built in the list's callback from the `Arc<WorkingStatus>`, without copying the files.
- **Focus trap in Changes.** The keys Space, Enter, Menu, Shift+F10 and Ctrl+Shift+Z are bound to the row's own contexts `changes-file` / `changes-conflict`, and a clicked row holds the focus itself. A row that leaves the screen is no longer built, so its focus handle dies and these keys and ↑/↓ stop working. Put a persistent focus handle (no Tab stop) with the same key context on the element around each group's list, and move the focus there when the focused row disappears: `cx.on_focus_lost` with `window.focus_lost_restore_target(cx)` gives exactly the closest living ancestor. The header button "Stage all" stays outside that context. Rows keep taking the focus on a click, so the ring and the visible row buttons do not change.
- Bounds for the conflict menu are recorded only for drawn rows, and an entry of a row that scrolled away is stale. The keyboard menu on an off-screen row first scrolls it into view, as `shift_f10_on_an_offscreen_row_scrolls_it_into_view_first` in `history_view.rs`; drop recorded bounds when the status changes or a row is not drawn.
- ↑/↓ in Changes do not scroll the selection into view today. That stays; it is in `followups.md`.
- Buttons of off-screen rows leave the Tab order: accepted by the audit, log it as an `ASSUMPTION`.

**Sidebar nodes (U3A; step S7).** Memoise the result of `tree_nodes` with a key of: `meta_version`, a counter bumped at every write of `sidebar_extras` (two places), the `hosting_view` pointer, filter, expansion, `selected_node`, `RemoteDisplays` by value (it is `PartialEq`). `Expansion` needs `PartialEq` or a counter. `remote_displays` still runs per frame, since it starts the public check; it grows with the remotes, not the branches. Keep the nodes and the derived `rows` in an `Rc`, not cloned per frame. In `sidebar.rs`, count a collapsed remote's branches without collecting and sorting them; compute sort keys once (`sort_by_cached_key`; leaf order must stay stable).

**Cached views (step S8, reused by S9).** Facts from GPUI's source that decide the design:
- `.cached(style)` reuses the last frame's output while bounds, content mask and text style are equal, the view was not notified and the window is not `refresh`ed. It needs a definite size: `size_full` inside a sized box.
- **A `notify` during a draw does not schedule a frame and does not count for the frame being drawn.** So the parent must not push new data into the cached child from its `render` and rely on `notify`: the old rows would stay on screen until something else redraws. Instead, when the pushed data differs from what the child holds, embed the child *without* `.cached` in that frame, else with it. The next frame then builds it once more and caches it.
- Inside a cached view `use_keyed_state`, wheel scrolling, hover styles and animations notify that view, and a dirty child makes its ancestors redraw, not its siblings. `window.focus`, theme and focus-modality changes refresh everything. The language is set once at start.
- `debug_bounds` of a reused view stay available to tests.
- A cached view is laid out on its own: font, size and colour it inherited must be equal; set them in the view if not.

**Sidebar tree view (U3B; step S8).** A `SidebarTree` entity holds the nodes, the scroll handle and a weak `RepositoryView`, and builds only the `Tree` with its callbacks. The scrollbars stay in `RepositoryView`: they read the handle on each of its frames, as now, including the second frame of `toggle_node`. In `ui/src/components/tree.rs` the mouse handlers change the keyboard marker without a notify and rely on the parent's redraw: notify the keyed state there, so that a click on the already selected row still moves the marker. The reveal of the current branch (`scroll_to_item`) is applied when the tree is laid out, so it must fall into a frame that builds the tree. Do not use `uniform_list`: section rows have a top margin and the scroll width depends on the widest row.

**Activity grid (U8; step S9).** The strip observes History and notifies on each of its changes; do it only when the day filter or its count changed. The heatmap goes into its own entity with the rule above; its inputs are compared by value, the counts by `Rc` pointer. Its size is fixed: take it from the constants in `ui/src/components/heatmap.rs`. There, the two `window.refresh()` calls (hover, keyboard cursor) become a notify of the keyed state. The scroll box and its pinning to the newest week stay in the strip.

**Commits known to the host (U9; step S10).** Measured with a stand-alone copy of the algorithm at 100,000 commits: about 34 ms per run, 5 ms of it the index; about 24 ms with borrowed parents, the audit's first step. It runs on the UI thread, again after each loaded page that a CI check follows. The background variant of the audit would keep the total work and delay CI. Instead, extend the set: the history walk uses `--date-order`, so a commit never comes before its children, and one pass over the *new* rows is enough (a row in the set adds its parents). Start over when the tips change or the rows were replaced: a reload with the same count must count as replaced, so compare a row generation, not only the count. Keep `reachable` as the reference in tests.

**Look at it (step S11).** The app was not run in M1–M3, because it would use the developer's settings. It can run with its own `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME` and `GNUPGHOME` in a temporary folder and without `DBUS_SESSION_BUS_ADDRESS` (no keychain), under `Xvfb`, with a generated repository. Confirm in the code where settings are stored before the first start. If it cannot draw there, write `Not verified:` and stop; never start it on the developer's profile.

## M4 — found work (S12)
F8 was reproduced on 2026-12-24: 400 runs of the `git::` and `ssh::` unit tests of git-core gave 18 failures, all in `hung_executable_times_out`, all with "could not run git: Text file busy (os error 26)".

Cause: `fs::write` opens the script for writing in the test process. A test on another thread that forks at that moment hands the handle to its child until the child's `exec`, and running the script meanwhile fails with ETXTBSY. The product is not affected: `Git::probe` never runs a file it has just written, so it gets no retry.

Fix: a separate `sh` process writes the script, as the other git-core tests do since M2. The test process then never holds a write handle. The hooks written in `network_ops.rs` and `merge_ops.rs` have the same pattern. They have not been seen failing, but git runs them in the same way. `run.sh` in `partial_staging.rs` is never executed and stays.
