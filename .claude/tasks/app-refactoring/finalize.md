# Finalize — whole mission

Date: 2026-12-25 · Profile: final · Range: d8e8619..881737e (M1–M5 as one, every milestone exceeds 150 lines) · Rounds: 2 · Exit: PASS

Tokens: Phase 0 n/a (forked) · Phase A 118k · Phase B 735k (4 agents) · Phase D: architecture 192k, performance 302k, security 231k, product 256k · review of the fixes 221k

## Round 1
- Phase 0: `/code-review high` (more than 150 lines; no narrow security trigger). 9 findings, no important one added by the mission. Fixed: picked diff lines moved to other lines when the diff changed; the palette's `git ls-files` kept inherited `GIT_*`; Create tag lost its push option after a failed remote read. The other 6 are follow-ups.
- Phase A (`reviewer`, static, with `requirements.md`): PASS, AC-1 to AC-7 met, 2 minor. Fixed: changes made while the watcher starts were not noticed; two doc comments torn apart in M5.
- Phase B (`/simplify`): applied: one `child::finish` instead of three copies, the two `git diff` runs of `file_patch` run at the same time, host fingerprints only when shown, no second copy of the sidebar rows, no pairwise path comparison in the watch plan, two duplicate ref helpers and `now_secs` removed, two tests use `open_test_window`, five bulk methods private. Skipped: settings save, path preview, environment helper (they touch more than they save).
- Phase C: skipped (`pr-review-toolkit` not available).
- Phase D: architecture PASS (4 minor); security, scoped to the changed surfaces, PASS (3 minor, all older); product PASS (3 minor); performance WARN with 2 major, both older than the mission and both fixed: an outside change during a reload was swallowed; a silent fetch or pull of the user never recovered. Also fixed: an SSH host `a,b` approved the key for `b`; Space acted on another file after the last row vanished.
- Coverage audit: not fired. Public API and services changed together with tests in every step, and Phase A matched them to the criteria.
- `/check`: clippy, app and git-core tests green.

## Round 2
- `reviewer` on the fixes: WARN, 1 major, 4 minor. All fixed: Space still acted when a middle or off-screen row vanished; a new baseline was still taken after lost watcher events; the limit for silence was too short for several prompts in a row; the watcher's first check skipped stashes, remotes and worktrees; the timeout text had no test.
- These last fixes were checked by tests and the gate, not by another independent review.
- Every behaviour fix of both rounds has a test seen failing without it, except the last four minor ones: the baseline after lost events and the lists in the watcher's first check have no test of their own, the longer limit is a constant, the timeout text got its test with the fix.
- Full gate on d9afa87: PASS, 1984 passed, 0 failed, 2 ignored (a timing measurement and the real keychain).

## Run
Debug build under Xvfb with a throwaway profile and no network: the watcher started, an outside commit and edit appeared without a click, and in the following 15 s of idling the app started no git process (counted by a wrapper). That build had the fixes of round 1, not yet those of round 2.

## Remaining findings
See `followups.md`, from "From the final review" on.

## Acknowledged risks
None.

## Commits added
d333d35, 6961492, 3dd5b50, d9afa87.
