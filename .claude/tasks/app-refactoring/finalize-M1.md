# Finalize — M1

Date: 2026-12-24 · Profile: milestone · Base: d8e8619 · Rounds: 1 · Exit: PASS

Tokens: Phase 0 n/a · Phase A 270k · security lens 72k

## Round 1
- Phase 0: `/code-review medium` (no narrow trigger). 4 findings: push and pull with a same-named tag (fixed), whole-hunk staging with hidden whitespace and a conflict marker label (nits).
- Phase A (`reviewer`): FAIL, 1 critical, 1 major, 5 minor. Fixed: converted text could be staged; the pull request dialog read a same-named tag; deleting a gone remote branch could delete a tag; `diff.submodule=log` emptied submodule patches; `forget_host` ran without the lock. Minor left: fallback fingerprint, `logs/refs` test.
- Phase B: skipped (milestone profile).
- Phase C: skipped (`pr-review-toolkit` not available).
- Phase D: security lens on the `known_hosts` code, run on the reviewer's escalation: WARN, 0 critical, 1 major, 5 minor. Fixed: Forget did nothing for hashed and `name,address` entries; a host starting with `-` reached `ssh-keyscan`. The other 4 are follow-ups.
- Coverage audit: skipped (milestone profile).
- `/check`: full M1 check green after the last fix.

## Acceptance
AC-1 met. AC-2 and AC-3 (M1's findings) met after the fixes above; the reviewer's unmet verdict was the converted-text and submodule findings. AC-7 met: every fix has a test seen failing without it, no test removed or weakened.
All `ASSUMPTION: done in <step>` lines: correct and in scope.

## Remaining findings
See `followups.md`, section "From the M1 review".

## Acknowledged risks
None.

## Commits added
1dd144e, 7719341, and "Forget hashed hosts and refuse option-like SSH hosts".
