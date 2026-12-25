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

## M5 — design
Checked on 2026-12-24 in the code after M4. All findings hold; the line numbers in the audit are old, so units are named by symbol here. Files are in `crates/app/src`. No new feature, text or look; no logic change except the merges named below.

**How to move code (every step).**
- Move text verbatim with a script that cuts by line range, not by retyping it: retyping thousands of lines risks silent changes. Then fix visibility and imports by hand with Edit. A script must not remove indentation itself: it would change multi-line string literals. Write the block as it is and let `rustfmt` indent it. Tried on `welcome.rs`: literals stay whole.
- Keep `foo.rs`, add `foo/bar.rs`. A child sees the private items and fields of its ancestors. An item that the parent, a sibling or `tests` uses gets `pub(super)`; something used outside the module keeps its visibility and is re-exported from `foo.rs`, so callers do not change. Fields that the parent builds or reads get `pub(super)`.
- An import that only `tests` still needs moves into the tests file. No `allow`.
- Doc comments, section comments and `cfg(test)` helpers move with their code. Tests stay in the module's `tests.rs` unless a step says otherwise.
- One unit per commit, `[app-refactoring] <step>: Move <unit>`; a step may have several. A logic change never shares a commit with a move.
- Proof of a move: `python3 audit/m5-moved.py <commit before>` (path relative to this folder, run from the repository root) prints every token gained or lost in the crate. Only visibility, `mod`, `use`, `impl` headers, `Self::`/`super::` paths, module comments and braces changed by `rustfmt` may appear; explain anything else. Read `git diff --color-moved=dimmed-zebra` for the order. Give the result in `progress.md`.
- `audit/m5-tests.sh` fails when a test that existed at the start of M5 (1,132 in `app`) is gone. It compares names without the module path.

**Tests out of the big files (A1; step S1).** `mod tests` of `repo_view`, `history_view`, `changes_view`, `project_session`, `sidebar`, `conflict_editor` and `welcome` becomes `#[cfg(test)] mod tests;` with `<module>/tests.rs`. One commit per file.

**Fixtures (A5; step S2).** In `test_support.rs`: `run_git(dir, args) -> String` (today's private `run_git_in`), `commit_file(dir, file, message) -> String` (adds one file, returns the hash), `set_settings(cx, Settings)` and `open_test_window(cx, size, build)`. Replace a local helper only where it does the same.
- `TempRepo::commit` runs `add -A`; most local helpers add one file. Do not swap them blindly.
- `run_git_in` ignores the machine's git configuration and commits as "Test"; the local helpers use "Test User" and the machine's configuration. A test that asserts the author, date or email keeps its own values (`welcome_activity.rs` `commit`, the `commit_at` helpers).
- `repo_watch.rs` keeps its own calls: they test the watcher against plain git (`GIT_OPTIONAL_LOCKS`). `main.rs` keeps its literals with `save_in_flight`/`dirty`. No assertion changes.

**Diff rows (A2; step S3).** New `diff_rows.rs` with the three `DIFF_*` constants, `diff_note`, `diff_width`, `split_width`, `diff_row`, `diff_gutter`, `diff_marker`, `split_row`, `split_gutter`, `split_content`, `styled_diff_text`, `token_color`, `diff_text_run`. Compared line by line: the copies differ only in these points, which become parameters of `split_row`:
- row id `split-row-` with a debug selector in details, `changes-split-row-` without one in Changes;
- a missing half is `pattern_slash(colors.active, 1., 5.)` in details, `colors.hover` in Changes;
- Changes has no syntax colours: pass `Highlighted::default()`, not colours of its own.
`emphasized_text` goes; `styled_diff_text` with empty spans gives the same runs, except for a range that is not on a char boundary, which it skips. The old code would make invalid runs there. Add a test with multi-byte text. `render_unified_rows` stays in `ChangesView`.

**Sidebar (A3; step S4).** `sidebar/menu.rs`: `SidebarMenuEntry` to `with_create_pull_request`. `sidebar/tree.rs`: `sidebar_nodes` to the second `impl TagRun`, with `RemoteDisplays`. `sidebar/worktree_panel.rs`: `worktree_panel_rows` to `worktree_row`. `Section`, `Expansion`, `SidebarExtras`, `read_sidebar_extras`, `commit_for` and the re-exports stay. `sidebar_tree.rs` (the cached view) is another thing: say so in the module comments, do not move it.

**Conflict model (A4; step S5).** `conflict_editor/model.rs`: `Cells` to `TextState`, up to `enum Load`. `TextState::box_style` returns theme colours: it becomes a free function in `conflict_editor.rs`, and the model has no `ui` or `gpui` types. The tests of the model go to `conflict_editor/model/tests.rs`; those of the view stay.

**Small duplicates (A14, A12; step S6).** One commit each:
- `unix_now` moves from `history_view.rs` to `format.rs`; the wrapper in `hosting_status.rs` goes; all callers use `crate::format::unix_now`.
- `git_text` in `pr_logic.rs` equals `raw_output` in `error_dialog.rs`: keep `raw_output`. Leave `git_cause` and `git_message`.
- `updater.rs` `verify` and `RepositoryView::worktrees_model` are called only by tests: `#[cfg(test)]` instead of `allow(dead_code)`.
- Doc comments on the wrong item: "One event from the worker" (on `JobMeta`, belongs to `NetworkEvent`) and "A repository's job ended" (on `clear_failure`, belongs to `bulk_repo_done`).
- `form_field.rs` with the `field_shell` of `new_project_dialog.rs`, used by all its callers, `create_pr_dialog.rs` `field` and `ref_dialog.rs` `field_shell`. The first drops an empty help text, the second always has the star and may have no control: keep both. `worktree_dialog.rs` `field` lays its errors out differently and stays.
`stash_then_checkout` stays in the app: moving it to `git-core` is optional in the audit and serves no AC.

**Folder picker and Locate (A8; step S7).** New `folder_picker.rs`: `Browse`, `pick_folder(prompt, cx)`, `picker_failed`, `LocateOutcome`, `locate_outcome`, and one function that shows the toast of a failed `LocateOutcome` (both copies use the same three texts). `PickerOutcome` and `locate_picker_failed` in `welcome.rs` go.
- Prompts stay per caller: `welcome.init.open` (today's `pick_folder`, project Locate too), `welcome.init.picker_prompt`, `welcome.recent.picker_prompt` with the name, `worktrees.dialog.picker_prompt`. The worktree dialog keeps `worktrees.dialog.picker_error`.
- Before the change the prompt is built before the picker opens; keep that. Do not merge `InitDialog` with `OpenRepoDialog`.

**`repo_view.rs` (A6; steps S8, S9, S13–S16).** The 106-odd fields stay private in `RepositoryView` and are not regrouped. Calls between clusters were counted in the current code; the compiler has the last word.
- `layout.rs` (S8): `TOOL_H`, `ToolbarLayout` to `effective_sidebar_width`. `TOOL_H` is used elsewhere.
- `hosting.rs` (S8): the second `impl RepositoryView` (`hosting_sync` to `render_checks`) and `From<&HostingState> for HostingView`.
- `details_dock.rs` (S9): `sync_details` to `set_diff`, `render_details` to `render_split_rows`, `full_message_text`, `muted_note`, `meta_row`.
- `network.rs` (S13): `NetworkActivity`, `JobMeta`, `JobEnv`, `NetworkEvent`, `NetworkRun`, the `BACKGROUND_FETCH_*`, `ACTIVATION_FETCH_MIN` and `NETWORK_POLL` constants, `ci_status_enabled`, `background_fetch_*`, `first_fetch_delay`, `fetch_due`, `follow_with_push`, `error_dialog_remedy`, `fetch_on_activation`, `start_background_fetch` to `show_push_result`.
- `watch.rs` (S14): `ReloadStamp`, `ParkState` (used outside), `CheckStart`, `CheckOutcome`, `CatchUp` with their functions, the `WATCH_*` and `QUIET_CHANGES_MIN` constants, `on_window_activated`, `note_reload`, `schedule_watcher`, `park`, `resume`, `reapply_view_settings`, `is_evictable`, `check_external_changes` to `rebaseline_fingerprint` except `note_fetched`, and `ref_snapshot`, `Fingerprint`, `read_fingerprint`, `ReloadDecision`, `decide_reload`. `start_watcher` does nothing under `cfg!(test)`: the tests do not see the live watcher, S18 does.
- `ref_actions.rs` (S15): `SWITCH_STASH`, `stash_then_checkout`, `RefChange`, `Cause`, `ref_change_for_dialog`, `handle_history_action` to `show_git_error`.
- `sidebar_pane.rs` (S16): `toggle_node` to `run_sidebar_action`, the worktree panel methods, `sync_sidebar_filter`, `ensure_sidebar`, `start_sidebar`, `set_sidebar_extras`, `render_sidebar` to `sidebar_rows`, `SidebarKey`. The five methods `sidebar_tree.rs` calls stay `pub(crate)`.
- Stays: the struct, `new`, `Render`, actions, toolbar, menus, palette, accounts (`host_links` to `default_remote_name`), create-PR glue, status bar.

**`history_view.rs` (A7; step S10).** `history_view/columns.rs`: the geometry and badge constants, `BadgeSpec`, `BadgeFit`, `badge_overflow`, `build_badges`, `measure_badge`, `Columns`, `ResizeColumn`, `columns`, the `clamp_*` functions, `fit_width` (used outside), `clipped_lanes`. `history_view/row_menu.rs`: `push_row_action` to the end of `impl RowMenu`. `history_view/render.rs`: `render_graph_header` to `status_strip`, `render_at`, and the text and skeleton helpers from `BodyText` on. `PAGE`, `SEARCH_DEBOUNCE`, `CLOCK_INTERVAL` and `STARTER_GITIGNORE` stay, and so do loading, paging, selection, filters, search and `next_page`, `layout_day`, `layout_branch`: they share generation counters, and splitting them would hide the ordering rules.

**`welcome.rs` and `project_session.rs` (A9, A10; step S11).** `welcome/init_dialog.rs`: `InitDialog` and `build_init_dialog`. `welcome/recent_row.rs`: `RowPlace`, `render_recent_row`, `inline_actions`, `folder_icon`, `branch_cell`, `RowMenu`, `MenuCommand`, `row_menu_entries`; `footer_link` between them stays. `project_session/bulk.rs`: `start_bulk` to `open_bulk_details`. `project_session/folder.rs`: `found_banner`, `open_add_dialog` to `finish_locate`. Switching, eviction and chrome pushing stay.

**Settings state (A11; step S12).** `app_settings.rs` with `AppSettings`, `update_settings`, `save_settings`, `finish_save`, `flush_settings` and their tests; `main.rs` re-exports them, so `crate::AppSettings` stays. The fields are private to the crate root today, so every module sees them; after the move `settings` needs `pub(crate)`, the others only as far as tests need. `save_then_update` belongs to the quit sequence and stays with its test.
Second commit: `read_settings(cx, |settings| …)` with `Settings::default()` as the fallback. Convert a read only where the fallback equals the default (`MONO` is 12 px, the same as the default). Do not convert:
- `Render` in `repo_view.rs`, `settings.dock.is_none()`: missing gives `false`, the default would give `true`;
- `reapply_view_settings`, `update_check.rs` (both) and `worktrees_model.rs` `merge_stored_recency`: a missing global means "do nothing";
- `account_settings`, `key_cap`: they borrow from the global.

**Changes drawing (A13; step S17).** `changes_view/render.rs`: `render_merge_banner`, `render` to `render_commit_box`, the row helpers only they use. Staging, reading, `open_conflict_menu` and `reveal_conflict_row` stay.

**Look at it (step S18).** As M4.S11, under Xvfb with a throwaway profile: compare the build of M5's start (`7ed6c68`) with the current one. New to look at: split and unified diffs in both panes; the three dialogs that use `form_field.rs` with an error showing; the "picker failed" toast (without a portal the picker fails, so Welcome, Clone and Add worktree each show their text); the live watcher after a file edit and a commit from outside.

## M5 — found work
F10 (scrollbar thumb drawn late in Changes) is a follow-up, see `followups.md`. No steps were added: S1–S18 cover all of A1–A14 except the optional part of A14.
