# Decisions — app-refactoring

## M1 — Data safety and the idle watcher loop
- DECISION: M1.S2 merges by the short name while git reads it as exactly that branch, and by full ref plus `-m` only when it is ambiguous — always using the full ref would also change the reflog and `merge.log` text — drop `names_only` in `ops.rs` to always use the full ref.
- ASSUMPTION: the rebase check now reads at most 1000 target commits, as the squash check already did — keeps memory and time bounded; an older rebase merge is unproven and the dialog asks — raise the limit in `patches_merged`.
- ASSUMPTION: done in M1.S2: patches ignore `diff.ignoreSubmodules` and `diff.submodule` — a hidden submodule change gave a false "merged" — remove the two flags from `FULL_PATCH`.
