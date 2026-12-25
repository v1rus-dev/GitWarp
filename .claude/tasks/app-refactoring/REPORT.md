# Report — app-refactoring

Branch `feature/app-refactoring`, 2026-12-25. All seven acceptance criteria are met on Linux. The full gate is green: 1984 tests passed, 0 failed, 2 ignored. **Not verified: Windows and macOS.** No PR was opened.

## Assumptions and decisions

From `requirements.md`:
- The scope is the audit findings only: no new features or look.
- The branch contains the unfinished "branch merged" fix it was started from.
- Git 2.31 stays the minimum version.
- Visible oddities that are product decisions stay as they were.

The full list with a way back for each is in `decisions.md`. What you are most likely to notice:
- Cherry-pick and revert are refused while another operation (merge, rebase, squash) is unfinished.
- Parts of a file cannot be staged when git shows a converted text or whitespace is hidden, because the patch would store something else. The app says so.
- Discarding an untracked nested repository reports an error instead of claiming success.
- A pull that already updates the work tree is not interrupted by a cancel.
- A silent background fetch is cancelled after 10 minutes, a silent fetch or pull of yours after 30. Background fetches never ask for a password.
- An account, project or recent entry deleted in one running copy of the app stays deleted, even if the other copy changed it. A second copy shows such changes only after a restart.
- A failed update download is retried after 15 minutes, but not after a local disk error or a failed verification.
- Picked diff lines are dropped when the file changes under them. When the selected file vanishes from Changes, Space does nothing until you select one.
- An SSH host written as `a,b` or with a wildcard gets no key dialog.

Public API of the library crates (used only inside this workspace):
- `git-core`: new fields on `DiffLine`, `FileDiff` and `HostKey`, new `Error` variants `InexactDiff`, `WhitespaceIgnored` and `NotRemoved`, and a `keys` argument for trusting and replacing host keys.
- `forge`: `ApiError::LocalFile`.

No dependency was added or updated. The settings folder now also holds `settings.json.lock`.

Screens accepted without you: none. No new screen was built.

## Not verified
- Windows and macOS in general: file watching, stopping git's child processes, `known_hosts`, settings lock.
- A git older than the one installed here (older versions were only imitated by a wrapper), and a reftable repository.
- A real SSH server, a real locked key, a real stalled connection, a real GitHub download, real LFS or git-crypt filters, PGP-signed tags, credential helpers with a window.
- Two real app processes with one settings file, git prompts in two real windows, and quitting with a staged update: covered by tests only.
- On screen: most new error texts, the host key dialog and the last fixes of the final session. The screen comparisons used one theme; time at 100,000 commits was not measured in the running app.

## What was built
- **M1, data safety.** The watcher no longer reacts to git's own reads, and it watches git folders created later. A branch counts as merged only when that is proven. Staging hunks and lines stores exactly the right bytes. A stash is reported only when one was made. Exactly the approved SSH key is saved.
- **M2, git and downloads.** No call hangs on a full pipe. Cancel returns at once and also stops git's children. Git's error text is kept. Staging works for any number of files. Fewer git processes run per refresh. Stalled downloads end after 30 seconds.
- **M3, services.** Refreshes no longer pile up or get lost. A failed settings save is kept, and two copies of the app merge their changes. Git prompts open in the window that started the job. An idle window has no polling timers.
- **M4, rendering.** File lists build only visible rows. The sidebar and the activity grid are redrawn only when they change. Superseded reads are dropped. CPU time for the same scrolling fell by 55–85 %, measured under a virtual display.
- **M5, structure.** The oversized files are split and duplicates merged:

| File in `crates/app/src` | Lines before | Lines now |
|---|---|---|
| `repo_view.rs` | 11338 | 3260 |
| `history_view.rs` | 6864 | 2378 |
| `changes_view.rs` | 4371 | 1970 |
| `project_session.rs` | 4088 | 1618 |
| `sidebar.rs` | 4026 | 218 |
| `conflict_editor.rs` | 3536 | 2179 |
| `welcome.rs` | 3531 | 1739 |

- **Final session.** The review of the whole branch found gaps the milestone reviews had missed; they are fixed. The important ones: outside changes made during a reload or while the watcher started were lost, a silent fetch or pull of yours never ended, picked lines could stage other lines, and Space could stage another file.

## Files and modules
124 files under `crates/`, about 42,000 lines added and 28,900 removed, mostly moved code and tests.
- New modules in `app`: `repo_view/*`, `changes_view/*`, `history_view/*`, `sidebar/*`, `welcome/*`, `project_session/*`, `conflict_editor/model`, `settings/merge`, `app_settings`, `sidebar_tree`, `activity_grid`, `diff_rows`, `form_field`, `folder_picker`, `path_preview`, `prompt_router`, `stall`, `wake`.
- New modules in `git-core`: `child`, `process_tree`.

## Verification
- Full gate on the last code commit (`d9afa87`): format, clippy without warnings, app and example builds, all tests including doc tests.
- Each milestone had its own review (`finalize-M1.md` to `finalize-M5.md`). The whole branch got a code scan, an acceptance review and four expert reviews, and the fixes one more review (`finalize.md`). The fixes made after that last review were checked by tests only.
- The app was run under a virtual display with a throwaway profile in M4, M5 and the final session. An outside commit and edit appeared without a click, and an idle repository started no git process in 15 seconds.

## How the plan changed
| Found while working | What became of it |
|---|---|
| F1 staging lines of a deleted file failed | done, M1.S9 |
| F2 a watcher call used an inherited git location | done, M1.S10 |
| F3 an old SSH key stayed trusted in a damaged `known_hosts` | done, M1.S11 |
| F5 cancel left git's children running | done, M2.S11 |
| F6 a full disk caused endless update downloads | done, M3.S12 |
| F8 tests failed at random with "Text file busy" | done, M4.S12 |
| F4, F7, F9, F10 | follow-ups, no criterion needs them |

M1 was also replanned once because `/tmp` was full. The mission now uses its own temporary folder, `/var/tmp/gitwarp-mission`.

## Deviations
- M5 moved code with a script instead of by hand, to keep it unchanged. Two comments were torn apart and are repaired.
- One unit test was removed together with the dead parser it tested; another test covers its cases.
- `stash_then_checkout` stayed in the app: the audit calls the move optional.

## Left for you
- Try the branch on Windows and macOS before a release.
- `followups.md` lists everything left open. Worth a look first:
  - A commit is reported as failed when only the status read after it fails, and with Amend a retry amends twice.
  - A security-key PIN asked by ssh is shown unmasked.
  - An already downloaded Beta update is installed after switching to Stable.
  - Closed dialogs stay in memory (F7).
- `target/` takes 69 GB. It is now listed in `.claude/acceptance.config.json` as rebuildable. Once that file is on the main branch, v1rus removes `target/` after three days without use; delete the entry if you do not want this.
