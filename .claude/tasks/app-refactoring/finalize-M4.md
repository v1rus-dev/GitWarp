# Finalize — M4

Date: 2026-12-24 · Profile: milestone · Base: d2ae0449 · Rounds: 1 · Exit: PASS

Tokens: Phase 0 n/a (forked) · Phase A 222k

## Round 1
- Phase 0: `/code-review medium` (no narrow trigger). 5 findings. Fixed: a focused Changes list emptied from outside kept the row keys, so Space acted on another group's file; Create tag, waiting for the remote, opened over another dialog; a misplaced test doc comment. Already in `followups.md`: arrows do not scroll the selection. Left as planned: Create tag takes the remote from the sidebar lists (design of M4.S1).
- Phase A (`reviewer`): PASS, 0 critical, 0 major, 3 minor. Fixed: after Space on the last unstaged row the list took the focus and a second Space unstaged the file (raised to BLOCK: hunk selection in the index could be lost, and before M4 the key did nothing). The Create tag dialog is the finding fixed above. NIT left below.
- Each of the three fixes has a test seen failing without it.
- Phase B: skipped (milestone profile).
- Phase C: skipped (milestone profile).
- Phase D: skipped (no narrow security trigger).
- Coverage audit: skipped (milestone profile).
- `/check`: full M4 check green after the fixes, 1964 tests passed.

## Acceptance
AC-5 and AC-7 (M4's part) met after the fixes: no test removed or weakened. On screen M4 was compared in M4.S11, dark theme only, before these focus fixes.
`ASSUMPTION: done in M4.S11`: correct and in scope.

## Remaining findings
- NIT: `hosting_status.rs`, `reach_outdated` and `set_reach` are test-only, so one assert checks a function the product no longer calls; the behaviour is covered by the `reach_start` tests.
- NIT: Create tag may offer a remote renamed outside the app until the sidebar reloads.

## Acknowledged risks
None.

## Commits added
"Fix the row keys and a late tag dialog found in review".
