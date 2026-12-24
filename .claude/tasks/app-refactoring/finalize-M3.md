# Finalize — M3

Date: 2026-12-24 · Profile: milestone · Base: 650226e · Rounds: 1 · Exit: PASS

Tokens: Phase 0 n/a (forked) · Phase A 241k

## Round 1
- Phase 0: `/code-review medium` (no narrow trigger). 4 findings, none reproduced by the scan. Fixed: a repository re-opened after the other process pushed it past the Recent limit was lost. Accepted choice, unchanged: no `SSH_ASKPASS` when the askpass listener failed to start (`decisions.md`). To follow-ups: a queued prompt of an ended job (older than M3). The fourth is Phase A's major.
- Phase A (`reviewer`): WARN, 0 critical, 1 major, 1 minor. Both fixed: a watcher `RESCAN` superseded the running status read instead of coalescing; the limit here dropped a repository the other process had just re-opened. Each fix has a test seen failing without it.
- Phase B: skipped (milestone profile).
- Phase C: skipped (milestone profile).
- Phase D: skipped (no narrow security trigger). The reviewer suggested the security lens for the askpass environment and job registration and found no defect there; left to the final review.
- Coverage audit: skipped (milestone profile).
- `/check`: full M3 check green after the fixes, 1909 tests passed.

## Acceptance
AC-4 (M3's part) met after the fixes. AC-5 (M3.S9) met. AC-7 met: no test removed or weakened, each fix has a regression test. The app was not run.
`ASSUMPTION: done in` M3.S6, M3.S8, M3.S10: correct and in scope.

## Remaining findings
See `followups.md`, section "From M3".

## Acknowledged risks
None.

## Commits added
"Keep a reopened repository that the list limit pushed out", "Coalesce the status read after lost watcher events".
