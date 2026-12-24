# Requirements — app-refactoring

Developer's request (2026-12-24, then offline): analyse the application, refactor it, find places to
optimise and improve, run it as a mission.

## Goal
Fix the confirmed defects and inefficiencies found by the audits in `audit/*.md`, and split the oversized
files, without changing the product's features or look.

## Assumptions
- ASSUMPTION: scope is the audit findings only, no new features or UI — the request is refactoring and optimisation — add work with `/v1rus-core:mission add`.
- ASSUMPTION: order is data safety, reliability, services, rendering, structure — the most valuable work lands first if the run stops early — reorder `todo` milestones.
- ASSUMPTION: the branch starts from the uncommitted "branch merged" fix on top of develop v0.6.1 — it was the latest work — rebase onto develop to drop it.
- ASSUMPTION: the declared minimum git (2.31) stays; older versions get a fallback — raising it is a product decision.
- ASSUMPTION: animation frame rate, hatching of empty split-diff halves and other visible differences stay as they are — product decisions, list them as follow-ups.

## Acceptance criteria
- **AC-1** — An open, idle repository starts no git processes because of git's own reads; outside changes, including in git folders created later, are still picked up.
- **AC-2** — No operation loses or corrupts user data in the audited cases: false "merged" with forced branch deletion, refused cherry-pick/revert, stash with nothing stashed, hunk and line staging, unapproved SSH host key.
- **AC-3** — git-core and forge give correct results regardless of user git config, inherited git environment, same-named tags, supported git version and change-set size; no call hangs on a full pipe; cancel returns promptly; error text is kept.
- **AC-4** — Background services do not pile up, lose or duplicate refreshes; settings survive a second process, a failed save and quitting; a stalled fetch or download recovers; git prompts open in the window that started the job.
- **AC-5** — Render work no longer grows with off-screen content in the file lists, sidebar and activity grid as described in `audit/ui-performance.md`; no git process or disk check runs on the UI thread in the audited paths; superseded reads that have not started are dropped.
- **AC-6** — The oversized files are split along the boundaries in `audit/architecture.md`, and the duplicates it lists are merged, with no behaviour change.
- **AC-7** — Behaviour, texts and visuals are otherwise unchanged; every bug fix has a regression test that fails without it; no existing test is removed or weakened; the full gate is green.

## Constraints
- No new or bumped dependencies, no gix migration, no field regrouping of `RepositoryView`.
- Work on the mission branch only. No PR, no release, no version bump.
- Tests use temporary repositories and settings only. Never read or write the developer's real app
  config, keychain, SSH files or `~/.gnupg`; signing tests must isolate `GNUPGHOME`.
- Code must build on Linux, Windows and macOS; OS-specific tests are gated. Only Linux can be run here:
  report the rest as `Not verified:`.
- Other builds share this machine: tests must not rely on tight timing.
- UI-visible steps: run the app when a display is available and compare with `docs/design`; otherwise add a `Not verified:` line.
- The product name in code is GitWarp only.

## Out of scope
Items the audits mark "leave alone", product decisions, and anything outside `crates/`.

Not checked: tracker, wiki, crash monitoring — no source is linked to this task.

<!-- CHECKPOINT: requirements DONE @ 2026-12-24 -->
